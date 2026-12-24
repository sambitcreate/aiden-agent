//! `auth/oauth/anthropic.js`: refreshing a Claude Pro/Max OAuth credential.
//!
//! Only the refresh is ported; the interactive login stays in the TypeScript app for v0.1. The
//! token endpoint is fixed; tests pass a loopback URL through [`refresh_anthropic_token_at`].
//! Error details carry `Error: <message>` without pi's JavaScript stack.

use std::time::Duration;

use aiden_json::{Object, Value};
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::api::HttpRequest;

/// `TOKEN_URL`.
pub const ANTHROPIC_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const ENCODED_CLIENT_ID: &str = "OWQxYzI1MGEtZTYxYi00NGQ5LTg4ZWQtNTk0NGQxOTYyZjVl";
const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

/// An OAuth credential as pi stores it. Its `Debug` never prints the tokens.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct OAuthCredential {
    #[serde(rename = "type")]
    pub kind: String,
    pub refresh: Value,
    pub access: Value,
    pub expires: f64,
}

impl std::fmt::Debug for OAuthCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthCredential")
            .field("kind", &self.kind)
            .field("refresh", &"<redacted>")
            .field("access", &"<redacted>")
            .field("expires", &self.expires)
            .finish()
    }
}

/// The decoded public client id.
pub fn anthropic_client_id() -> String {
    base64::engine::general_purpose::STANDARD
        .decode(ENCODED_CLIENT_ID)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

/// The refresh request (`postJson(TOKEN_URL, {...})`).
pub fn refresh_request(url: &str, refresh_token: &str) -> HttpRequest {
    let mut body = Object::new();
    body.insert("grant_type", Value::from("refresh_token"));
    body.insert("client_id", Value::from(anthropic_client_id()));
    body.insert("refresh_token", Value::from(refresh_token));
    HttpRequest {
        url: url.to_owned(),
        headers: vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("accept".to_owned(), "application/json".to_owned()),
        ],
        body: aiden_json::to_string(&Value::Object(body)),
    }
}

/// What a refused token request may say of the answer: `; error=<code>` for the OAuth `error` code, or
/// nothing. The rest of the answer can hold tokens.
pub fn refused_token_code(body: &str) -> String {
    let answer = aiden_json::parse(body).ok();
    let code = answer.as_ref().and_then(|answer| answer.get("error")).and_then(Value::as_str);
    let named = |code: &&str| code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    code.filter(named).map(|code| format!("; error={code}")).unwrap_or_default()
}

/// Turn the token endpoint's answer into a credential. `now_ms` is `Date.now()`.
///
/// Pi copies the answer into its errors (`dist/auth/oauth/anthropic.js`). An answer can hold the new
/// tokens, and the error is shown and logged, so here an error names at most the OAuth `error` code.
pub fn parse_refresh_response(url: &str, status: u16, body: &str, now_ms: f64) -> Result<OAuthCredential, String> {
    if !(200..300).contains(&status) {
        let code = refused_token_code(body);
        let inner = format!("HTTP request failed. status={status}; url={url}{code}");
        return Err(format!("Anthropic token refresh request failed. url={url}; details=Error: {inner}"));
    }
    let data = aiden_json::parse(body).map_err(|e| {
        format!("Anthropic token refresh returned invalid JSON. status={status}; url={url}; details=SyntaxError: {e}")
    })?;
    let expires_in = data.get("expires_in").and_then(Value::as_f64).unwrap_or(f64::NAN);
    Ok(OAuthCredential {
        kind: "oauth".to_owned(),
        refresh: data.get("refresh_token").cloned().unwrap_or(Value::Null),
        access: data.get("access_token").cloned().unwrap_or(Value::Null),
        expires: now_ms + expires_in * 1000.0 - 5.0 * 60.0 * 1000.0,
    })
}

/// `refreshAnthropicToken(refreshToken)` against the fixed endpoint.
pub fn refresh_anthropic_token(clock: &dyn aiden_core::Clock, refresh_token: &str) -> Result<OAuthCredential, String> {
    refresh_anthropic_token_at(ANTHROPIC_TOKEN_URL, clock, refresh_token)
}

/// [`refresh_anthropic_token`] against `url` (tests use a loopback server).
pub fn refresh_anthropic_token_at(
    url: &str,
    clock: &dyn aiden_core::Clock,
    refresh_token: &str,
) -> Result<OAuthCredential, String> {
    let request = refresh_request(url, refresh_token);
    let agent: ureq::Agent = aiden_net_trust::agent_config_for(url)
        .http_status_as_error(false)
        .timeout_global(Some(REFRESH_TIMEOUT))
        .build()
        .into();
    let mut builder = agent.post(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let mut response = builder.send(request.body.as_bytes()).map_err(|e| {
        format!("Anthropic token refresh request failed. url={url}; details=TypeError: fetch failed; cause=Error: {e}")
    })?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Anthropic token refresh request failed. url={url}; details=Error: {e}"))?;
    parse_refresh_response(url, status, &body, clock.now_ms() as f64)
}

/// pi's `oauth.toAuth` for a stored OAuth credential: the access token is the API key, and no
/// headers are added (Codex and the other subscription providers).
pub fn oauth_to_auth(credential: &aiden_json::Value) -> Option<aiden_json::Object> {
    let access = credential.get("access").and_then(aiden_json::Value::as_str).filter(|a| !a.is_empty())?;
    let mut auth = aiden_json::Object::new();
    auth.insert("apiKey", aiden_json::Value::from(access));
    Some(auth)
}
