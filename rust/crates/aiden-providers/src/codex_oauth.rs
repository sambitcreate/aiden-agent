//! Pi's `auth/oauth/openai-codex.js` with its `device-code.js`, `callback-server.js` and
//! `pkce.js`: signing in to ChatGPT through the browser or with a device code, and refreshing.
//!
//! The endpoints are fixed in the app ([`CodexOAuthEndpoints::default`]); tests point the two
//! that are requested at a loopback server. The pages a person is sent to are always OpenAI's.
//! Messages here may quote the token server: [`crate::auth_flow`] and [`crate::codex_provider`]
//! classify them and show sentences of their own.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, IdSource, RandomIds, SystemClock};
use aiden_json::{Object, Value};
use aiden_pi_ai::api::openai_codex_responses::account_id;
use url::form_urlencoded;

use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthOption, AuthPrompt, AuthPromptKind};
use crate::http::{FetchError, FetchRequest, FetchResponse, HttpFetch, UreqFetch};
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
const LOGIN_CANCELLED: &str = "Login cancelled";

const MINIMUM_INTERVAL_MS: i64 = 1_000;
const SLOW_DOWN_INTERVAL_INCREMENT_MS: i64 = 5_000;
const REQUEST_TIMEOUT_MS: u64 = 30_000;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// How often a wait looks at its signal.
const SIGNAL_POLL: Duration = Duration::from_millis(10);
/// How long a browser may take to send its request line and headers.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CALLBACK_REQUEST_BYTES: u64 = 64 * 1024;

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

/// Waits for a duration, or until the signal aborts.
pub type Pause = dyn Fn(Duration, &CancelToken) + Send + Sync;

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

enum Poll {
    Complete { code: String, verifier: String },
    Pending,
    SlowDown,
}

impl CodexOAuth {
    /// The app's own sign-in. `PI_OAUTH_CALLBACK_HOST` moves the callback server as it does in Pi.
    pub fn new(env: &EnvSnapshot) -> Self {
        let host = env.get("PI_OAUTH_CALLBACK_HOST").filter(|host| !host.is_empty()).unwrap_or("127.0.0.1");
        Self {
            endpoints: CodexOAuthEndpoints::default(),
            http: Arc::new(UreqFetch),
            callback: (host.to_owned(), CALLBACK_PORT),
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
        let response = self
            .http
            .fetch(&form_request(&self.endpoints.token, &form))
            .map_err(|error| PiError::new(format!("OpenAI Codex token refresh error: {}", fetch_message(&error))))?;
        self.read_token(&response, "refresh").and_then(|token| credential_from(&token)).map_err(PiError::new)
    }

    fn login_browser(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let verifier = base64_url(&random_bytes());
        let state: String = random_bytes().iter().take(16).map(|byte| format!("{byte:02x}")).collect();
        let (done, outcome) = channel();
        let server = CallbackServer::start(&self.callback, &state, done.clone());
        interaction.notify(AuthEvent::AuthUrl {
            url: authorize_url(&verifier, &state),
            instructions: Some("A browser window should open. Complete login to finish.".to_owned()),
        })?;

        // The person may paste the redirect URL when the browser cannot reach this computer.
        let pasted = CancelToken::new();
        let mut prompt = AuthPrompt::new(
            AuthPromptKind::ManualCode,
            "Complete login in your browser, or paste the authorization code / redirect URL here:",
        )
        .with_placeholder(REDIRECT_URI);
        prompt.signal = Some(pasted.clone());
        let person = interaction.clone();
        std::thread::spawn(move || done.send(Received::Pasted(person.prompt(prompt))).ok());

        let received = loop {
            match outcome.recv_timeout(SIGNAL_POLL) {
                Ok(received) => break Ok(received),
                Err(RecvTimeoutError::Timeout) if !signal.is_aborted() => {}
                Err(_) => break Err(AuthFailure::new(LOGIN_CANCELLED)),
            }
        };
        pasted.abort();
        drop(server);
        let code = match received? {
            Received::Callback(code) => code.map_err(AuthFailure::new)?,
            Received::Pasted(input) => {
                let (code, returned) = parse_authorization_input(&input?);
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
        let response = self.send(request, signal)?;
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

    /// `pollOAuthDeviceCodeFlow`.
    fn poll_device(&self, device: &Device, signal: &CancelToken) -> Result<(String, String), AuthFailure> {
        let deadline = (self.now_ms)() + DEVICE_CODE_TIMEOUT_SECONDS * 1_000;
        let mut interval = MINIMUM_INTERVAL_MS.max((device.interval_seconds * 1_000.0) as i64);
        let mut slowed_down = false;
        while (self.now_ms)() < deadline {
            if signal.is_aborted() {
                return Err(AuthFailure::new(LOGIN_CANCELLED));
            }
            match self.poll_device_once(device, signal)? {
                Poll::Complete { code, verifier } => return Ok((code, verifier)),
                Poll::Pending => {}
                Poll::SlowDown => {
                    slowed_down = true;
                    interval += SLOW_DOWN_INTERVAL_INCREMENT_MS;
                }
            }
            let remaining = deadline - (self.now_ms)();
            if remaining <= 0 {
                break;
            }
            (self.pause)(Duration::from_millis(interval.min(remaining).unsigned_abs()), signal);
        }
        Err(AuthFailure::new(if signal.is_aborted() {
            LOGIN_CANCELLED
        } else if slowed_down {
            "Device flow timed out after one or more slow_down responses. This is often caused by clock drift in WSL or VM environments. Please sync or restart the VM clock and try again."
        } else {
            "Device flow timed out"
        }))
    }

    fn poll_device_once(&self, device: &Device, signal: &CancelToken) -> Result<Poll, AuthFailure> {
        let fields = [("device_auth_id", device.auth_id.as_str()), ("user_code", device.user_code.as_str())];
        let response = self.send(json_request(&self.endpoints.device_token, &fields), signal)?;
        if ok(&response) {
            let json = read_json(&response).map_err(AuthFailure::new)?;
            return match (filled(&json, "authorization_code"), filled(&json, "code_verifier")) {
                (Some(code), Some(verifier)) => Ok(Poll::Complete { code, verifier }),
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
            Some("slow_down") => Ok(Poll::SlowDown),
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
        let response = self.send(form_request(&self.endpoints.token, &form), signal)?;
        self.read_token(&response, "exchange").and_then(|token| credential_from(&token)).map_err(AuthFailure::new)
    }

    /// `fetchWithLoginCancellation`: a cancelled sign-in stops waiting at once.
    fn send(&self, request: FetchRequest, signal: &CancelToken) -> Result<FetchResponse, AuthFailure> {
        let (done, result) = channel();
        let http = Arc::clone(&self.http);
        if signal.is_aborted() {
            return Err(AuthFailure::new(LOGIN_CANCELLED));
        }
        std::thread::spawn(move || done.send(http.fetch(&request)).ok());
        loop {
            match result.recv_timeout(SIGNAL_POLL) {
                Ok(answer) => {
                    return answer.map_err(|error| AuthFailure::named("TypeError", fetch_message(&error)));
                }
                Err(_) if signal.is_aborted() => return Err(AuthFailure::new(LOGIN_CANCELLED)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(AuthFailure::named("TypeError", "fetch failed")),
            }
        }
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

fn ok(response: &FetchResponse) -> bool {
    (200..300).contains(&response.status)
}

fn quoted_body(response: &FetchResponse) -> String {
    let body = String::from_utf8_lossy(&response.body);
    if body.is_empty() { String::new() } else { format!(": {body}") }
}

fn read_json(response: &FetchResponse) -> Result<Value, String> {
    aiden_json::parse_bytes(&response.body).map_err(|error| format!("Invalid JSON response: {error}"))
}

fn filled(json: &Value, name: &str) -> Option<String> {
    json.get(name).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// What `fetch` throws. The detail names no credential but stays out of the message like Node's.
fn fetch_message(_error: &FetchError) -> &'static str {
    "fetch failed"
}

fn request(url: &str, content_type: &str, body: String) -> FetchRequest {
    FetchRequest {
        method: "POST",
        url: url.to_owned(),
        headers: vec![("content-type".to_owned(), content_type.to_owned())],
        body: Some(body),
        timeout_ms: REQUEST_TIMEOUT_MS,
        max_bytes: MAX_RESPONSE_BYTES,
        redirect: Some("error"),
    }
}

fn form_request(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    let body = form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    request(url, "application/x-www-form-urlencoded", body)
}

fn json_request(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    let body: Object = fields.iter().map(|(name, value)| ((*name).to_owned(), Value::from(*value))).collect();
    request(url, "application/json", aiden_json::to_string(&Value::Object(body)))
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

/// Waits without holding up a cancellation.
fn pause(time: Duration, signal: &CancelToken) {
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
fn random_bytes() -> [u8; 32] {
    let seed = format!("{}{}{}", RandomIds.uuid(), RandomIds.uuid(), RandomIds.uuid());
    aiden_fs::sha256::sha256(seed.as_bytes())
}

/// `base64urlEncode`: no padding.
fn base64_url(bytes: &[u8]) -> String {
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

fn first(query: &str, name: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

/// `parseAuthorizationInput`: the code and state in a redirect URL, `code#state`, a query or a
/// bare code.
fn parse_authorization_input(input: &str) -> (Option<String>, Option<String>) {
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

/// How the authorization code arrived.
enum Received {
    Callback(Result<String, String>),
    Pasted(Result<String, AuthFailure>),
}

/// `startOAuthCallbackServer`. Dropping it closes the port.
struct CallbackServer {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CallbackServer {
    /// `None` when the port cannot be used.
    fn start((host, port): &(String, u16), state: &str, done: Sender<Received>) -> Option<Self> {
        let listener = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind((host.as_str(), *port))).ok()?;
        listener.set_nonblocking(true).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let callback = Arc::new(Callback { state: state.to_owned(), done: Mutex::new(Some(done)) });
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let (_open, never) = channel::<()>();
            while !stopped.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    never.recv_timeout(SIGNAL_POLL).ok();
                    continue;
                };
                // A browser may open a connection it never uses, so each has its own thread.
                let callback = Arc::clone(&callback);
                std::thread::spawn(move || callback.serve(stream));
            }
        });
        Some(Self { stop, thread: Some(thread) })
    }
}

impl Drop for CallbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

struct Callback {
    state: String,
    /// Taken by the redirect that ends the wait.
    done: Mutex<Option<Sender<Received>>>,
}

impl Callback {
    fn serve(&self, stream: TcpStream) {
        let usable =
            stream.set_nonblocking(false).is_ok() && stream.set_read_timeout(Some(CALLBACK_READ_TIMEOUT)).is_ok();
        let Some(target) = usable.then(|| read_target(&stream)).flatten() else { return };
        let (status, page, outcome) = self.answer(&target);
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
            page.len()
        );
        // The page comes first; a browser that left already does not undo the sign-in.
        (&stream).write_all(response.as_bytes()).ok();
        if let Some((done, outcome)) = outcome {
            done.send(Received::Callback(outcome)).ok();
        }
    }

    #[allow(clippy::type_complexity, reason = "status, page and, once, how the wait ends")]
    fn answer(
        &self,
        target: &(String, String),
    ) -> (&'static str, String, Option<(Sender<Received>, Result<String, String>)>) {
        const BAD_REQUEST: &str = "400 Bad Request";
        let (method, target) = target;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = query.split('#').next().unwrap_or_default();
        if method != "GET" || path != CALLBACK_PATH {
            return ("404 Not Found", error_page("Callback route not found.", None), None);
        }
        if first(query, "state").as_deref() != Some(&self.state) {
            return (BAD_REQUEST, error_page("State mismatch.", None), None);
        }
        let mut waiting = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.is_none() {
            return ("409 Conflict", error_page("This sign-in has already been handled.", None), None);
        }
        if let Some(error) = first(query, "error").filter(|error| !error.is_empty()) {
            let description = first(query, "error_description").unwrap_or(error);
            let page = error_page("OpenAI authorization failed.", Some(&description));
            let outcome = Err(format!("OpenAI authorization failed: {description}"));
            return (BAD_REQUEST, page, waiting.take().map(|done| (done, outcome)));
        }
        let Some(code) = first(query, "code").filter(|code| !code.is_empty()) else {
            return (BAD_REQUEST, error_page("Missing authorization code.", None), None);
        };
        let page = page(
            "Aiden Agent sign-in successful",
            "Your OpenAI account is connected to Aiden Agent. You can close this window.",
            None,
        );
        ("200 OK", page, waiting.take().map(|done| (done, Ok(code))))
    }
}

/// The request's method and target, once its headers have been read.
fn read_target(stream: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream.take(MAX_CALLBACK_REQUEST_BYTES));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let target = (parts.next()?.to_owned(), parts.next()?.to_owned());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 || header.trim_end().is_empty() {
            return Some(target);
        }
    }
}

fn escape_html(value: &str) -> String {
    let value = value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    value.replace('"', "&quot;").replace('\'', "&#39;")
}

fn error_page(message: &str, details: Option<&str>) -> String {
    page("Aiden Agent sign-in failed", message, details)
}

/// `renderPage`, without Pi's embedded logo.
fn page(heading: &str, message: &str, details: Option<&str>) -> String {
    let (heading, message) = (escape_html(heading), escape_html(message));
    let details = details.map(|text| format!("<p><code>{}</code></p>", escape_html(text))).unwrap_or_default();
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{heading}</title><style>\
         html{{color-scheme:dark}}body{{margin:0;min-height:100vh;display:flex;align-items:center;\
         justify-content:center;background:#09090b;color:#fafafa;font-family:system-ui,sans-serif;\
         text-align:center}}p{{color:#a1a1aa}}</style></head><body><main><h1>{heading}</h1><p>{message}</p>\
         {details}</main></body></html>"
    )
}
