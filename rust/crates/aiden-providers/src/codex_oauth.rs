//! Pi's `auth/oauth/openai-codex.js` with its `device-code.js`, `callback-server.js` and
//! `pkce.js`: signing in to ChatGPT through the browser or with a device code, and refreshing.
//!
//! The endpoints are fixed in the app ([`CodexOAuthEndpoints::default`]); tests point the two
//! that are requested at a loopback server. The pages a person is sent to are always OpenAI's.
//! Messages here may quote the token server: [`crate::auth_flow`] and [`crate::codex_provider`]
//! classify them and show sentences of their own.

use std::sync::Arc;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_pi_ai::api::openai_codex_responses::account_id;
use url::form_urlencoded;

use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthOption, AuthPrompt, AuthPromptKind};
use crate::http::{FetchResponse, HttpFetch, UreqFetch};
use crate::oauth::callback::{Arrived, CallbackOptions, CallbackWait};
use crate::oauth::device_code::{DevicePolling, Poll, poll_device_code};
use crate::oauth::shared::{
    Pause, REFRESH_LIMIT, base64_url, callback_host, filled, form_request, json_request, ok, parse_authorization_input,
    pause, random_bytes, read_json, send, within,
};
use crate::pi_remote_catalog::{CancelToken, Credential, OAuthAuth, PiError};

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
const CALLBACK_PATH: &str = "/auth/callback";
const CALLBACK_PORT: u16 = 1455;
const DEVICE_VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";
const DEVICE_REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";
const DEVICE_CODE_TIMEOUT_SECONDS: i64 = 15 * 60;
const SCOPE: &str = "openid profile email offline_access";
const BROWSER_METHOD: &str = "browser";
const DEVICE_CODE_METHOD: &str = "device_code";

/// The three endpoints Aiden itself calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexOAuthEndpoints {
    /// `TOKEN_URL`.
    pub token: String,
    /// `DEVICE_USER_CODE_URL`.
    pub device_user_code: String,
    /// `DEVICE_TOKEN_URL`.
    pub device_token: String,
}

impl Default for CodexOAuthEndpoints {
    fn default() -> Self {
        Self {
            token: "https://auth.openai.com/oauth/token".to_owned(),
            device_user_code: "https://auth.openai.com/api/accounts/deviceauth/usercode".to_owned(),
            device_token: "https://auth.openai.com/api/accounts/deviceauth/token".to_owned(),
        }
    }
}

/// `openaiCodexOAuth`.
#[derive(Clone)]
pub struct CodexOAuth {
    /// Where tokens and device codes come from.
    pub endpoints: CodexOAuthEndpoints,
    /// Sends the requests.
    pub http: Arc<dyn HttpFetch>,
    /// Where the browser's redirect is received. ChatGPT only redirects to port 1455; when it is
    /// taken (the Codex CLI uses it too) the person pastes the redirect URL instead.
    pub callback: (String, u16),
    /// `Date.now()`.
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Waits between device-code checks.
    pub pause: Arc<Pause>,
}

impl std::fmt::Debug for CodexOAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexOAuth")
            .field("endpoints", &self.endpoints)
            .field("callback", &self.callback)
            .finish_non_exhaustive()
    }
}

/// `readTokenResponse`'s answer.
struct Token {
    access: String,
    refresh: String,
    expires: f64,
}

struct Device {
    auth_id: String,
    user_code: String,
    interval_seconds: f64,
}

impl CodexOAuth {
    /// The app's own sign-in. `PI_OAUTH_CALLBACK_HOST` moves the callback server as it does in Pi.
    pub fn new(env: &EnvSnapshot) -> Self {
        Self {
            endpoints: CodexOAuthEndpoints::default(),
            http: Arc::new(UreqFetch),
            callback: (callback_host(env), CALLBACK_PORT),
            now_ms: Arc::new(|| SystemClock::new().now_ms()),
            pause: Arc::new(pause),
        }
    }

    /// Pi's provider record. Signing in needs a person, so `login` only says so: the app calls
    /// [`Self::login`] with the window's interaction.
    pub fn provider(&self) -> OAuthAuth {
        let oauth = self.clone();
        OAuthAuth {
            name: "OpenAI (ChatGPT Plus/Pro)".to_owned(),
            login: Arc::new(|| Err(PiError::new("ChatGPT sign-in needs an interactive window."))),
            refresh: Arc::new(move |credential| oauth.refresh(credential)),
            to_auth: Arc::new(|credential| {
                let mut auth = Object::new();
                auth.insert("apiKey", credential.get("access").cloned().unwrap_or(Value::Null));
                Ok(Value::Object(auth))
            }),
        }
    }

    /// `login()`: asks how to sign in, then signs in. Nothing is stored.
    ///
    /// # Errors
    /// The person cancelled, or ChatGPT did not complete the sign-in.
    pub fn login(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let option =
            |id: &str, label: &str| AuthOption { id: id.to_owned(), label: label.to_owned(), description: None };
        let methods = vec![
            option(BROWSER_METHOD, "Browser login (default)"),
            option(DEVICE_CODE_METHOD, "Device code login (headless)"),
        ];
        let prompt = AuthPrompt::new(AuthPromptKind::Select(methods), "Select OpenAI Codex login method:");
        match interaction.prompt(prompt)?.as_str() {
            BROWSER_METHOD => self.login_browser(interaction),
            DEVICE_CODE_METHOD => self.login_device_code(interaction),
            method => Err(AuthFailure::new(format!("Unknown OpenAI Codex login method: {method}"))),
        }
    }

    /// `refresh()`.
    ///
    /// # Errors
    /// The token server could not be reached or refused.
    pub fn refresh(&self, credential: &Credential) -> Result<Credential, PiError> {
        let refresh = credential.get("refresh").and_then(Value::as_str).unwrap_or_default();
        let form = [("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", CLIENT_ID)];
        let request = form_request(&self.endpoints.token, &form);
        let response = within(REFRESH_LIMIT, |signal| send(&self.http, request, signal))
            .map_err(|failure| PiError::new(format!("OpenAI Codex token refresh error: {}", failure.message)))?;
        self.read_token(&response, "refresh").and_then(|token| credential_from(&token)).map_err(PiError::new)
    }

    fn login_browser(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let verifier = base64_url(&random_bytes());
        let state: String = random_bytes().iter().take(16).map(|byte| format!("{byte:02x}")).collect();
        let options = CallbackOptions::new("OpenAI", CALLBACK_PATH).with_state(&state);
        let callback = CallbackWait::start(&self.callback.0, self.callback.1, options)
            .unwrap_or_else(|_| CallbackWait::without_server());
        interaction.notify(AuthEvent::AuthUrl {
            url: authorize_url(&verifier, &state),
            instructions: Some("A browser window should open. Complete login to finish.".to_owned()),
        })?;

        // The person may paste the redirect URL when the browser cannot reach this computer.
        let prompt = AuthPrompt::new(
            AuthPromptKind::ManualCode,
            "Complete login in your browser, or paste the authorization code / redirect URL here:",
        )
        .with_placeholder(REDIRECT_URI);
        let code = match callback.wait(interaction, Some(prompt))? {
            Arrived::Callback(code) => code.as_str().unwrap_or_default().to_owned(),
            Arrived::Pasted(input) => {
                let (code, returned) = parse_authorization_input(&input);
                if returned.is_some_and(|returned| !returned.is_empty() && returned != state) {
                    return Err(AuthFailure::new("State mismatch"));
                }
                code.unwrap_or_default()
            }
        };
        if code.is_empty() {
            return Err(AuthFailure::new("Missing authorization code"));
        }
        self.exchange(&code, &verifier, REDIRECT_URI, &signal)
    }

    fn login_device_code(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let device = self.start_device(&signal)?;
        interaction.notify(AuthEvent::DeviceCode {
            user_code: device.user_code.clone(),
            verification_uri: DEVICE_VERIFICATION_URI.to_owned(),
            interval_seconds: Some(device.interval_seconds),
            expires_in_seconds: Some(DEVICE_CODE_TIMEOUT_SECONDS as f64),
        })?;
        let (code, verifier) = self.poll_device(&device, &signal)?;
        self.exchange(&code, &verifier, DEVICE_REDIRECT_URI, &signal)
    }

    fn start_device(&self, signal: &CancelToken) -> Result<Device, AuthFailure> {
        let request = json_request(&self.endpoints.device_user_code, &[("client_id", CLIENT_ID)]);
        let response = send(&self.http, request, signal)?;
        if !ok(&response) {
            if response.status == 404 {
                return Err(AuthFailure::new(
                    "OpenAI Codex device code login is not enabled for this server. Use browser login or verify the server URL.",
                ));
            }
            return Err(AuthFailure::new(format!(
                "OpenAI Codex device code request failed with status {}{}",
                response.status,
                quoted_body(&response)
            )));
        }
        let json = read_json(&response).map_err(AuthFailure::new)?;
        let interval = match json.get("interval") {
            Some(Value::String(text)) if text.trim().is_empty() => Some(0.0),
            Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
            other => other.and_then(Value::as_f64),
        };
        let interval = interval.filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
        match (filled(&json, "device_auth_id"), filled(&json, "user_code"), interval) {
            (Some(auth_id), Some(user_code), Some(interval_seconds)) => {
                Ok(Device { auth_id, user_code, interval_seconds })
            }
            _ => Err(AuthFailure::new(format!(
                "Invalid OpenAI Codex device code response: {}",
                aiden_json::to_string(&json)
            ))),
        }
    }

    fn poll_device(&self, device: &Device, signal: &CancelToken) -> Result<(String, String), AuthFailure> {
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds: Some(device.interval_seconds),
            expires_in_seconds: Some(DEVICE_CODE_TIMEOUT_SECONDS as f64),
            wait_before_first_poll: false,
        };
        poll_device_code(&polling, signal, || self.poll_device_once(device, signal))
    }

    fn poll_device_once(&self, device: &Device, signal: &CancelToken) -> Result<Poll<(String, String)>, AuthFailure> {
        let fields = [("device_auth_id", device.auth_id.as_str()), ("user_code", device.user_code.as_str())];
        let response = send(&self.http, json_request(&self.endpoints.device_token, &fields), signal)?;
        if ok(&response) {
            let json = read_json(&response).map_err(AuthFailure::new)?;
            return match (filled(&json, "authorization_code"), filled(&json, "code_verifier")) {
                (Some(code), Some(verifier)) => Ok(Poll::Complete((code, verifier))),
                _ => Err(AuthFailure::new(format!(
                    "Invalid OpenAI Codex device auth token response: {}",
                    aiden_json::to_string(&json)
                ))),
            };
        }
        if matches!(response.status, 403 | 404) {
            return Ok(Poll::Pending);
        }
        let error = read_json(&response).ok().and_then(|json| json.get("error").cloned());
        let code = match &error {
            Some(Value::Object(error)) => error.get("code").and_then(Value::as_str),
            other => other.as_ref().and_then(Value::as_str),
        };
        match code {
            Some("deviceauth_authorization_pending") => Ok(Poll::Pending),
            Some("slow_down") => Ok(Poll::SlowDown(None)),
            _ => Err(AuthFailure::new(format!(
                "OpenAI Codex device auth failed with status {}{}",
                response.status,
                quoted_body(&response)
            ))),
        }
    }

    fn exchange(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
        ];
        let response = send(&self.http, form_request(&self.endpoints.token, &form), signal)?;
        self.read_token(&response, "exchange").and_then(|token| credential_from(&token)).map_err(AuthFailure::new)
    }

    fn read_token(&self, response: &FetchResponse, operation: &str) -> Result<Token, String> {
        if !ok(response) {
            let text = String::from_utf8_lossy(&response.body);
            let reason = ureq::http::StatusCode::from_u16(response.status).ok();
            let reason = reason.and_then(|status| status.canonical_reason()).unwrap_or_default();
            let text = if text.is_empty() { reason } else { &text };
            return Err(format!("OpenAI Codex token {operation} failed ({}): {text}", response.status));
        }
        let json = read_json(response)?;
        let expires_in = json.get("expires_in").and_then(Value::as_f64);
        match (filled(&json, "access_token"), filled(&json, "refresh_token"), expires_in) {
            (Some(access), Some(refresh), Some(expires_in)) => {
                Ok(Token { access, refresh, expires: (self.now_ms)() as f64 + expires_in * 1_000.0 })
            }
            _ => {
                Err(format!("OpenAI Codex token {operation} response missing fields: {}", aiden_json::to_string(&json)))
            }
        }
    }
}

fn quoted_body(response: &FetchResponse) -> String {
    let body = String::from_utf8_lossy(&response.body);
    if body.is_empty() { String::new() } else { format!(": {body}") }
}

fn credential_from(token: &Token) -> Result<Credential, String> {
    let account = account_id(&token.access).ok_or("Failed to extract accountId from token")?;
    let mut credential = Object::new();
    credential.insert("type", Value::from("oauth"));
    credential.insert("access", Value::from(token.access.as_str()));
    credential.insert("refresh", Value::from(token.refresh.as_str()));
    credential.insert("expires", Value::Number(token.expires));
    credential.insert("accountId", Value::from(account));
    Ok(Value::Object(credential))
}

/// `createAuthorizationFlow`.
fn authorize_url(verifier: &str, state: &str) -> String {
    let challenge = base64_url(&aiden_fs::sha256::sha256(verifier.as_bytes()));
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", REDIRECT_URI),
            ("scope", SCOPE),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("originator", "pi"),
        ])
        .finish();
    format!("{AUTHORIZE_URL}?{query}")
}
