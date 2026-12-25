//! What the sign-ins share: PKCE values, authorization input, and requests that stop with the
//! sign-in.

use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, IdSource, RandomIds, SystemClock};
use aiden_json::{Object, Value};
use url::form_urlencoded;

use crate::auth_flow::AuthFailure;
use crate::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use crate::pi_remote_catalog::CancelToken;

pub(crate) const LOGIN_CANCELLED: &str = "Login cancelled";
const TIMED_OUT: &str = "The request timed out.";
/// `refreshStoredOAuthCredential`'s `AbortSignal.timeout`: what one whole refresh may take, with
/// its retries and the pauses between them.
pub(crate) const REFRESH_LIMIT: Duration = Duration::from_secs(15);
/// How often a wait looks at its signal.
pub(crate) const SIGNAL_POLL: Duration = Duration::from_millis(10);

const REQUEST_TIMEOUT_MS: u64 = 30_000;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Waits for a duration, or until the signal aborts.
pub type Pause = dyn Fn(Duration, &CancelToken) + Send + Sync;

/// `PI_OAUTH_CALLBACK_HOST`: where the callback server listens.
pub(crate) fn callback_host(env: &EnvSnapshot) -> String {
    env.get("PI_OAUTH_CALLBACK_HOST").filter(|host| !host.is_empty()).unwrap_or("127.0.0.1").to_owned()
}

/// Waits without holding up a cancellation.
pub(crate) fn pause(time: Duration, signal: &CancelToken) {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + time;
    let (_open, never) = channel::<()>();
    while !signal.is_aborted() {
        let left = deadline.saturating_sub(clock.monotonic());
        if left.is_zero() {
            return;
        }
        never.recv_timeout(left.min(SIGNAL_POLL * 2)).ok();
    }
}

/// 32 unpredictable bytes: a digest over three random (v4) UUIDs, 366 bits from the system.
pub(crate) fn random_bytes() -> [u8; 32] {
    let seed = format!("{}{}{}", RandomIds.uuid(), RandomIds.uuid(), RandomIds.uuid());
    aiden_fs::sha256::sha256(seed.as_bytes())
}

/// `base64urlEncode`: no padding.
pub(crate) fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().chain([&0, &0]).take(3).fold(0_u32, |group, byte| group << 8 | u32::from(*byte));
        for index in 0..=chunk.len() {
            encoded.push(char::from(ALPHABET[(group >> (18 - 6 * index) & 63) as usize]));
        }
    }
    encoded
}

/// `generatePKCE`: the verifier and its S256 challenge.
pub(crate) fn pkce() -> (String, String) {
    let verifier = base64_url(&random_bytes());
    let challenge = base64_url(&aiden_fs::sha256::sha256(verifier.as_bytes()));
    (verifier, challenge)
}

/// `base?fields`.
pub(crate) fn with_query(base: &str, fields: &[(&str, &str)]) -> String {
    let query = form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    format!("{base}?{query}")
}

/// `URLSearchParams.get`.
pub(crate) fn first(query: &str, name: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

/// `parseAuthorizationInput`: the code and state in a redirect URL, `code#state`, a query or a
/// bare code.
pub(crate) fn parse_authorization_input(input: &str) -> (Option<String>, Option<String>) {
    let value = input.trim();
    if value.is_empty() {
        return (None, None);
    }
    if let Ok(url) = url::Url::parse(value) {
        let query = url.query().unwrap_or_default();
        return (first(query, "code"), first(query, "state"));
    }
    if let Some((code, rest)) = value.split_once('#') {
        return (Some(code.to_owned()), rest.split('#').next().map(str::to_owned));
    }
    if value.contains("code=") {
        let query = value.strip_prefix('?').unwrap_or(value);
        return (first(query, "code"), first(query, "state"));
    }
    (Some(value.to_owned()), None)
}

/// `trustedHttpUrl`: the web page `value` names, normalized. Anything else (a file, an app link)
/// must not reach the platform's opener.
pub(crate) fn trusted_http_url(value: Option<&Value>) -> Option<String> {
    let url = url::Url::parse(value?.as_str()?).ok()?;
    matches!(url.scheme(), "https" | "http").then(|| url.to_string())
}

pub(crate) fn ok(response: &FetchResponse) -> bool {
    (200..300).contains(&response.status)
}

pub(crate) fn read_json(response: &FetchResponse) -> Result<Value, String> {
    aiden_json::parse_bytes(&response.body).map_err(|error| format!("Invalid JSON response: {error}"))
}

/// The answer's object, or `null` for anything else.
pub(crate) fn json_or_null(response: &FetchResponse) -> Value {
    read_json(response).ok().filter(|json| json.as_object().is_some()).unwrap_or(Value::Null)
}

/// A non-empty text field.
pub(crate) fn filled(json: &Value, name: &str) -> Option<String> {
    json.get(name).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// A number above zero.
pub(crate) fn positive(json: &Value, name: &str) -> Option<f64> {
    json.get(name).and_then(Value::as_f64).filter(|number| number.is_finite() && *number > 0.0)
}

/// The error codes a message may show: OAuth 2.0 (RFC 6749, 5.2 and 4.1.2.1), the device flow
/// (RFC 8628, 3.5) and GitHub's own for its device flow.
const KNOWN_ERROR_CODES: [&str; 20] = [
    "access_denied",
    "authorization_pending",
    "bad_refresh_token",
    "bad_verification_code",
    "device_flow_disabled",
    "expired_token",
    "incorrect_client_credentials",
    "incorrect_device_code",
    "invalid_client",
    "invalid_grant",
    "invalid_request",
    "invalid_scope",
    "invalid_token",
    "server_error",
    "slow_down",
    "temporarily_unavailable",
    "token_expired",
    "unauthorized_client",
    "unsupported_grant_type",
    "unsupported_response_type",
];

/// `": code"` for the error code an OAuth server answered with, when it is one the standards or
/// GitHub name. Anything else stays out of every message: a server may repeat the token or code it
/// was sent (Pi quotes the whole body).
pub(crate) fn error_code(json: &Value) -> String {
    let code = match json.get("error") {
        Some(Value::Object(error)) => error.get("code").and_then(Value::as_str),
        other => other.and_then(Value::as_str),
    };
    code.filter(|code| KNOWN_ERROR_CODES.contains(code)).map(|code| format!(": {code}")).unwrap_or_default()
}

/// What `fetch` throws. The transport's detail stays out of the message like Node's.
pub(crate) fn fetch_failure(error: &FetchError) -> AuthFailure {
    match error {
        FetchError::Timeout => AuthFailure::new(TIMED_OUT),
        _ => AuthFailure::named("TypeError", "fetch failed"),
    }
}

/// `AbortSignal.timeout(limit)`: runs `work` with a signal that aborts when the time is up.
pub(crate) fn within<T>(
    limit: Duration,
    work: impl FnOnce(&CancelToken) -> Result<T, AuthFailure>,
) -> Result<T, AuthFailure> {
    let signal = CancelToken::new();
    let alarm = signal.clone();
    let (working, finished) = channel::<()>();
    std::thread::spawn(move || {
        if finished.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            alarm.abort();
        }
    });
    let result = work(&signal);
    drop(working);
    result.map_err(|failure| if signal.is_aborted() { AuthFailure::new(TIMED_OUT) } else { failure })
}

/// Runs a request that ends with the sign-in: a cancelled one stops waiting at once
/// (`fetchWithLoginCancellation`).
pub(crate) fn send(
    http: &Arc<dyn HttpFetch>,
    request: FetchRequest,
    signal: &CancelToken,
) -> Result<FetchResponse, AuthFailure> {
    if signal.is_aborted() {
        return Err(AuthFailure::new(LOGIN_CANCELLED));
    }
    let (done, result) = channel();
    let http = Arc::clone(http);
    std::thread::spawn(move || done.send(http.fetch(&request)).ok());
    loop {
        match result.recv_timeout(SIGNAL_POLL) {
            Ok(answer) => return answer.map_err(|error| fetch_failure(&error)),
            Err(_) if signal.is_aborted() => return Err(AuthFailure::new(LOGIN_CANCELLED)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(AuthFailure::named("TypeError", "fetch failed")),
        }
    }
}

pub(crate) fn post(url: &str, headers: &[(&str, &str)], body: String) -> FetchRequest {
    FetchRequest {
        method: "POST",
        url: url.to_owned(),
        headers: header_list(headers),
        body: Some(body),
        timeout_ms: REQUEST_TIMEOUT_MS,
        max_bytes: MAX_RESPONSE_BYTES,
        redirect: Some("error"),
    }
}

pub(crate) fn get(url: &str, headers: &[(&str, &str)]) -> FetchRequest {
    let mut request = FetchRequest::get(url, header_list(headers), REQUEST_TIMEOUT_MS, MAX_RESPONSE_BYTES);
    request.redirect = Some("error");
    request
}

fn header_list(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

pub(crate) fn form_body(fields: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish()
}

pub(crate) fn json_body(fields: &[(&str, &str)]) -> String {
    let body: Object = fields.iter().map(|(name, value)| ((*name).to_owned(), Value::from(*value))).collect();
    aiden_json::to_string(&Value::Object(body))
}

pub(crate) fn form_request(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    post(url, &[("content-type", "application/x-www-form-urlencoded")], form_body(fields))
}

/// [`form_request`] that asks for a JSON answer.
pub(crate) fn form_for_json(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    let headers = [("accept", "application/json"), ("content-type", "application/x-www-form-urlencoded")];
    post(url, &headers, form_body(fields))
}

pub(crate) fn json_request(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    post(url, &[("content-type", "application/json")], json_body(fields))
}
