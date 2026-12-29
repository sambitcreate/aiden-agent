//! Rust-only: Pi's ChatGPT sign-in (`auth/oauth/openai-codex.js` in the pinned dependency) run
//! through the real flow coordinator. The token server is a fake and the browser's redirect
//! arrives on a loopback port; nothing reaches OpenAI.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_providers::auth_flow::{
    AUTH_EVENT_CHANNEL, AUTH_PROMPT_CHANNEL, AuthBackend, AuthFailure, AuthFlowCoordinator, AuthFlowDependencies,
    AuthInteraction, AuthOwner, AuthResponseRequest, AuthStartRequest, AuthType, LogoutBackend, RemoveListener,
};
use aiden_providers::codex_oauth::CodexOAuth;
use aiden_providers::http::{FetchRequest, FetchResponse};
use aiden_providers::pi_remote_catalog::Credential;
use url::{Url, form_urlencoded};

use crate::support::FakeFetch;

const FLOW: &str = "11111111-1111-4111-8111-111111111111";
const NOW: i64 = 1_767_225_600_000;
const WAIT: Duration = Duration::from_secs(20);
const CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// `{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_1"}}` as a JWT.
const ACCESS: &str = "h.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdF8xIn19.s";

fn answer(status: u16, body: &str) -> FetchResponse {
    FetchResponse { status, body: body.as_bytes().to_vec(), ..FetchResponse::default() }
}

fn tokens() -> FetchResponse {
    answer(200, &format!("{{\"access_token\":\"{ACCESS}\",\"refresh_token\":\"refresh-2\",\"expires_in\":3600}}"))
}

fn signed_in() -> Credential {
    json!({ "type": "oauth", "access": ACCESS, "refresh": "refresh-2", "expires": (NOW + 3_600_000) as f64,
        "accountId": "acct_1" })
}

fn fields(request: &FetchRequest) -> Vec<(String, String)> {
    form_urlencoded::parse(request.body.as_deref().unwrap_or_default().as_bytes()).into_owned().collect()
}

fn field(request: &FetchRequest, name: &str) -> String {
    fields(request).into_iter().find(|(key, _)| key == name).map(|(_, value)| value).unwrap_or_default()
}

struct Window(Mutex<Sender<(String, Value)>>);

impl AuthOwner for Window {
    fn id(&self) -> i64 {
        1
    }
    fn document_id(&self) -> String {
        "settings".to_owned()
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        self.0.lock().unwrap().send((channel.to_owned(), payload)).map_err(|error| error.to_string())
    }
    fn on_invalidated(&self, _: Box<dyn Fn() + Send + Sync>) -> RemoveListener {
        Box::new(|| {})
    }
}

/// Hands what the sign-in returned to the test.
struct Backend {
    oauth: CodexOAuth,
    outcome: Mutex<Sender<Result<Value, AuthFailure>>>,
}

impl LogoutBackend for Backend {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        Ok(Value::Null)
    }
    fn logout(&self) -> Result<(), AuthFailure> {
        Ok(())
    }
}

impl AuthBackend for Backend {
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
        let outcome = self.oauth.login(interaction);
        self.outcome.lock().unwrap().send(outcome.clone()).unwrap();
        outcome
    }
    fn commit_credential(&self, _: Value) -> Result<Option<String>, AuthFailure> {
        Ok(None)
    }
}

struct SignIn {
    flow: AuthFlowCoordinator,
    window: Arc<Window>,
    messages: Receiver<(String, Value)>,
    outcome: Receiver<Result<Value, AuthFailure>>,
    opened: Receiver<String>,
}

impl SignIn {
    fn start(oauth: CodexOAuth) -> Self {
        let (send, messages) = channel();
        let (done, outcome) = channel();
        let (open, opened) = channel();
        let window = Arc::new(Window(Mutex::new(send)));
        let backend: Arc<dyn AuthBackend> = Arc::new(Backend { oauth, outcome: Mutex::new(done) });
        let open = Mutex::new(open);
        let flow = AuthFlowCoordinator::new(AuthFlowDependencies::new(
            move |_, _| Ok(Arc::clone(&backend)),
            move |url| {
                open.lock().unwrap().send(url.to_owned()).ok();
                Ok(())
            },
        ));
        flow.start(Arc::clone(&window) as Arc<dyn AuthOwner>, &request()).unwrap();
        Self { flow, window, messages, outcome, opened }
    }

    fn next(&self, channel: &str) -> Value {
        loop {
            let (name, payload) = self.messages.recv_timeout(WAIT).unwrap();
            if name == channel {
                return payload;
            }
        }
    }

    fn respond(&self, prompt: &Value, value: &str) {
        let response = AuthResponseRequest {
            flow_id: FLOW.to_owned(),
            provider_id: "openai-codex".to_owned(),
            prompt_id: text(prompt, "promptId"),
            value: value.to_owned(),
        };
        self.flow.respond(self.window.as_ref(), &response).unwrap();
    }

    /// Picks the sign-in method at `index`.
    fn choose(&self, index: usize) {
        let prompt = self.next(AUTH_PROMPT_CHANNEL);
        assert_eq!(text(&prompt, "type"), "select");
        let Some(Value::Array(options)) = prompt.get("options") else { panic!("no options: {prompt:?}") };
        assert_eq!(options.len(), 2);
        self.respond(&prompt, &text(&options[index], "id"));
    }

    /// Picks the browser; returns the page that was opened.
    fn browser(&self) -> Url {
        self.choose(0);
        Url::parse(&self.opened.recv_timeout(WAIT).unwrap()).unwrap()
    }

    fn finish(&self) -> Result<Value, String> {
        self.outcome.recv_timeout(WAIT).unwrap().map_err(|failure| failure.message)
    }
}

fn request() -> AuthStartRequest {
    AuthStartRequest { flow_id: FLOW.to_owned(), provider_id: "openai-codex".to_owned(), auth_type: AuthType::OAuth }
}

fn text(value: &Value, name: &str) -> String {
    value.get(name).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn query(url: &Url, name: &str) -> String {
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// A sign-in whose token server is `fetch` and whose callback uses a free port.
fn oauth(fetch: &FakeFetch) -> CodexOAuth {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    CodexOAuth {
        http: Arc::new(fetch.clone()),
        callback: ("127.0.0.1".to_owned(), port),
        now_ms: Arc::new(|| NOW),
        ..CodexOAuth::new(&EnvSnapshot::empty())
    }
}

/// The browser following a redirect; returns the status line and the page.
fn redirect(port: u16, method: &str, target: &str) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(socket, "{method} {target} HTTP/1.1\r\nhost: localhost\r\n\r\n").unwrap();
    let mut page = String::new();
    socket.read_to_string(&mut page).unwrap();
    page
}

#[test]
fn the_browser_sign_in_checks_the_redirect_and_exchanges_its_code_with_pkce() {
    let fetch = FakeFetch::new(|_| Ok(tokens()));
    let oauth = oauth(&fetch);
    let port = oauth.callback.1;
    let sign_in = SignIn::start(oauth);
    let page = sign_in.browser();

    assert_eq!(&page[..url::Position::AfterPath], "https://auth.openai.com/oauth/authorize");
    for (name, value) in [
        ("response_type", "code"),
        ("client_id", CLIENT),
        ("redirect_uri", "http://localhost:1455/auth/callback"),
        ("scope", "openid profile email offline_access"),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "pi"),
    ] {
        assert_eq!(query(&page, name), value, "{name}");
    }
    let state = query(&page, "state");
    assert_eq!(state.len(), 32);

    // Nothing but this sign-in's own redirect ends the wait.
    assert!(redirect(port, "GET", "/favicon.ico").starts_with("HTTP/1.1 404"));
    assert!(redirect(port, "POST", &format!("/auth/callback?code=c&state={state}")).starts_with("HTTP/1.1 404"));
    let forged = redirect(port, "GET", "/auth/callback?code=stolen&state=other");
    assert!(forged.starts_with("HTTP/1.1 400") && forged.contains("State mismatch."), "{forged}");
    let empty = redirect(port, "GET", &format!("/auth/callback?state={state}"));
    assert!(empty.starts_with("HTTP/1.1 400") && empty.contains("Missing authorization code."), "{empty}");
    assert!(fetch.urls().is_empty());

    let done = redirect(port, "GET", &format!("/auth/callback?code=code%201&state={state}"));
    assert!(done.starts_with("HTTP/1.1 200") && done.contains("You can close this window."), "{done}");
    assert_eq!(sign_in.finish(), Ok(signed_in()));

    let requests = fetch.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].method, requests[0].url.as_str()), ("POST", "https://auth.openai.com/oauth/token"));
    for (name, value) in [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT),
        ("code", "code 1"),
        ("redirect_uri", "http://localhost:1455/auth/callback"),
    ] {
        assert_eq!(field(&requests[0], name), value, "{name}");
    }
    // The verifier sent now is the one the authorize page was given the hash of.
    let verifier = field(&requests[0], "code_verifier");
    assert!(verifier.len() >= 43, "{verifier}");
    let digest = aiden_fs::sha256::sha256(verifier.as_bytes());
    assert_eq!(decode_base64_url(&query(&page, "code_challenge")), digest);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the port is released");
}

fn decode_base64_url(text: &str) -> Vec<u8> {
    let digit = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'-' => 62,
        b'_' => 63,
        _ => panic!("not base64url: {text}"),
    };
    let bits: Vec<u8> = text.bytes().flat_map(|c| (0..6).rev().map(move |bit| digit(c) >> bit & 1)).collect();
    bits.as_chunks::<8>().0.iter().map(|byte| byte.iter().fold(0, |value, bit| value << 1 | bit)).collect()
}

#[test]
fn a_refused_browser_sign_in_ends_with_the_reason_and_escapes_it_on_the_page() {
    let fetch = FakeFetch::new(|_| Ok(tokens()));
    let oauth = oauth(&fetch);
    let port = oauth.callback.1;
    let sign_in = SignIn::start(oauth);
    let state = query(&sign_in.browser(), "state");
    let target = format!("/auth/callback?error=access_denied&error_description=%3Cb%3ENo%3C%2Fb%3E&state={state}");
    let page = redirect(port, "GET", &target);
    assert!(page.starts_with("HTTP/1.1 400") && page.contains("&lt;b&gt;No&lt;/b&gt;"), "{page}");
    assert_eq!(sign_in.finish(), Err("OpenAI authorization failed: <b>No</b>".to_owned()));
    assert!(fetch.urls().is_empty());
}

#[test]
fn a_pasted_redirect_works_in_every_form_when_the_port_is_taken() {
    for form in
        ["http://localhost:1455/auth/callback?code=pasted&state={}", "pasted#{}", "code=pasted&state={}", "pasted"]
    {
        let fetch = FakeFetch::new(|_| Ok(tokens()));
        let mut oauth = oauth(&fetch);
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        oauth.callback.1 = taken.local_addr().unwrap().port();
        let sign_in = SignIn::start(oauth);
        let state = query(&sign_in.browser(), "state");
        let prompt = sign_in.next(AUTH_PROMPT_CHANNEL);
        assert_eq!(text(&prompt, "type"), "manual_code");
        sign_in.respond(&prompt, &form.replace("{}", &state));
        assert_eq!(sign_in.finish(), Ok(signed_in()), "{form}");
        assert_eq!(field(&fetch.requests.lock().unwrap()[0], "code"), "pasted", "{form}");
    }
}

#[test]
fn a_pasted_redirect_of_another_sign_in_or_without_a_code_is_refused() {
    for (pasted, expected) in [("code#other-state", "State mismatch"), ("  ", "Missing authorization code")] {
        let fetch = FakeFetch::new(|_| Ok(tokens()));
        let sign_in = SignIn::start(oauth(&fetch));
        sign_in.browser();
        sign_in.respond(&sign_in.next(AUTH_PROMPT_CHANNEL), pasted);
        assert_eq!(sign_in.finish(), Err(expected.to_owned()));
        assert!(fetch.urls().is_empty());
    }
}

#[test]
fn cancelling_a_browser_sign_in_releases_the_port() {
    let fetch = FakeFetch::new(|_| Ok(tokens()));
    let oauth = oauth(&fetch);
    let port = oauth.callback.1;
    let sign_in = SignIn::start(oauth);
    sign_in.browser();
    sign_in.flow.cancel(sign_in.window.as_ref(), &request()).unwrap();
    assert!(sign_in.finish().is_err());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert!(fetch.urls().is_empty());
}

#[test]
fn a_failed_exchange_never_quotes_the_answer() {
    for (response, expected) in [
        (answer(400, "bad code"), "OpenAI Codex token exchange failed (400)"),
        (
            answer(400, "{\"error\":\"invalid_grant\",\"code\":\"bad code\"}"),
            "OpenAI Codex token exchange failed (400): invalid_grant",
        ),
        (answer(500, ""), "OpenAI Codex token exchange failed (500)"),
        (answer(200, "{\"access_token\":\"opaque\"}"), "OpenAI Codex token exchange response missing fields"),
        (
            answer(200, "{\"access_token\":\"opaque\",\"refresh_token\":\"r\",\"expires_in\":1}"),
            "Failed to extract accountId from token",
        ),
    ] {
        let fetch = FakeFetch::new(move |_| Ok(response.clone()));
        let sign_in = SignIn::start(oauth(&fetch));
        sign_in.browser();
        sign_in.respond(&sign_in.next(AUTH_PROMPT_CHANNEL), "code");
        assert_eq!(sign_in.finish(), Err(expected.to_owned()));
        let shown = aiden_json::to_string(&sign_in.next(aiden_providers::auth_flow::AUTH_ERROR_CHANNEL));
        assert!(!shown.contains("OpenAI Codex token") && !shown.contains("bad code"), "{shown}");
    }
}

/// A clock the device-code pauses move, and the pauses it was asked for.
fn paced(oauth: &mut CodexOAuth) -> Arc<Mutex<Vec<u64>>> {
    let now = Arc::new(AtomicI64::new(NOW));
    let pauses = Arc::new(Mutex::new(Vec::new()));
    let (read, asked) = (Arc::clone(&now), Arc::clone(&pauses));
    oauth.now_ms = Arc::new(move || read.load(SeqCst));
    oauth.pause = Arc::new(move |time, _| {
        now.fetch_add(i64::try_from(time.as_millis()).unwrap(), SeqCst);
        asked.lock().unwrap().push(time.as_secs());
    });
    pauses
}

const DEVICE: &str = "{\"device_auth_id\":\"device-1\",\"user_code\":\"ABCD-EFGH\",\"interval\":\"5\"}";

/// A server that starts a device sign-in and then answers each check in turn, repeating the last.
fn device_server(checks: Vec<FetchResponse>) -> FakeFetch {
    let checks = Mutex::new(checks);
    FakeFetch::new(move |request| {
        Ok(match request.url.rsplit('/').next().unwrap() {
            "usercode" => answer(200, DEVICE),
            "token" if request.url.contains("deviceauth") => {
                let mut checks = checks.lock().unwrap();
                if checks.len() > 1 { checks.remove(0) } else { checks[0].clone() }
            }
            _ => tokens(),
        })
    })
}

#[test]
fn the_device_code_sign_in_waits_slows_down_and_then_exchanges() {
    let fetch = device_server(vec![
        answer(403, "{}"),
        answer(400, "{\"error\":{\"code\":\"deviceauth_authorization_pending\"}}"),
        answer(429, "{\"error\":\"slow_down\"}"),
        answer(404, ""),
        answer(200, "{\"authorization_code\":\"device-code\",\"code_verifier\":\"device-verifier\"}"),
    ]);
    let mut oauth = oauth(&fetch);
    let pauses = paced(&mut oauth);
    let sign_in = SignIn::start(oauth);
    sign_in.choose(1);
    let event = sign_in.next(AUTH_EVENT_CHANNEL);
    assert_eq!(text(&event, "type"), "device_code");
    assert_eq!(text(&event, "userCode"), "ABCD-EFGH");
    assert_eq!(text(&event, "verificationUri"), "https://auth.openai.com/codex/device");
    assert_eq!(event.get("expiresInSeconds").and_then(Value::as_f64), Some(900.0));
    assert!(sign_in.finish().is_ok());
    assert_eq!(*pauses.lock().unwrap(), [5, 5, 10, 10]);

    let requests = fetch.requests.lock().unwrap().clone();
    assert_eq!(requests[0].url, "https://auth.openai.com/api/accounts/deviceauth/usercode");
    assert_eq!(aiden_json::parse(requests[0].body.as_deref().unwrap()).unwrap(), json!({ "client_id": CLIENT }));
    assert_eq!(requests[1].url, "https://auth.openai.com/api/accounts/deviceauth/token");
    assert_eq!(
        aiden_json::parse(requests[1].body.as_deref().unwrap()).unwrap(),
        json!({ "device_auth_id": "device-1", "user_code": "ABCD-EFGH" })
    );
    let exchange = requests.last().unwrap();
    assert_eq!(field(exchange, "code"), "device-code");
    assert_eq!(field(exchange, "code_verifier"), "device-verifier");
    assert_eq!(field(exchange, "redirect_uri"), "https://auth.openai.com/deviceauth/callback");
}

#[test]
fn a_device_code_sign_in_that_fails_or_expires_says_why() {
    let run = |checks: Vec<FetchResponse>| {
        let mut oauth = oauth(&device_server(checks));
        paced(&mut oauth);
        let sign_in = SignIn::start(oauth);
        sign_in.choose(1);
        sign_in.finish().unwrap_err()
    };
    assert_eq!(
        run(vec![answer(400, "{\"error\":\"expired_token\"}")]),
        "OpenAI Codex device auth failed with status 400: {\"error\":\"expired_token\"}"
    );
    assert_eq!(run(vec![answer(403, "")]), "Device flow timed out");
    let slow = run(vec![answer(429, "{\"error\":\"slow_down\"}"), answer(403, "")]);
    assert!(slow.starts_with("Device flow timed out after one or more slow_down responses."), "{slow}");
}

#[test]
fn a_device_code_sign_in_that_cannot_start_says_why() {
    for (response, expected) in [
        (
            answer(404, ""),
            "OpenAI Codex device code login is not enabled for this server. Use browser login or verify the server URL.",
        ),
        (answer(500, "down"), "OpenAI Codex device code request failed with status 500: down"),
        (answer(200, "{\"user_code\":\"A\"}"), "Invalid OpenAI Codex device code response: {\"user_code\":\"A\"}"),
    ] {
        let sign_in = SignIn::start(oauth(&FakeFetch::new(move |_| Ok(response.clone()))));
        sign_in.choose(1);
        assert_eq!(sign_in.finish(), Err(expected.to_owned()));
    }
}

#[test]
fn cancelling_a_device_code_sign_in_stops_the_checks() {
    let fetch = device_server(vec![answer(403, "")]);
    let sign_in = SignIn::start(oauth(&fetch));
    sign_in.choose(1);
    sign_in.next(AUTH_EVENT_CHANNEL);
    sign_in.flow.cancel(sign_in.window.as_ref(), &request()).unwrap();
    assert_eq!(sign_in.finish(), Err("Login cancelled".to_owned()));
    assert!(fetch.urls().iter().all(|url| !url.ends_with("/oauth/token")));
}

#[test]
fn refreshing_rotates_the_token_and_keeps_the_account() {
    let fetch = FakeFetch::new(|_| Ok(tokens()));
    let provider = oauth(&fetch).provider();
    let stored =
        json!({ "type": "oauth", "access": "old", "refresh": "refresh-1", "expires": 0, "accountId": "acct_1" });
    let refreshed = (provider.refresh)(&stored).unwrap();
    assert_eq!(refreshed, signed_in());
    let requests = fetch.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let sent = |name: &str| field(&requests[0], name);
    assert_eq!((sent("grant_type"), sent("refresh_token")), ("refresh_token".to_owned(), "refresh-1".to_owned()));
    assert_eq!(sent("client_id"), CLIENT);
    assert_eq!((provider.to_auth)(&refreshed).unwrap(), json!({ "apiKey": ACCESS }));

    fetch.set(|_| Ok(answer(401, "{\"error\":\"invalid_grant\"}")));
    let refused = (provider.refresh)(&stored).unwrap_err();
    assert_eq!(refused.message, "OpenAI Codex token refresh failed (401): invalid_grant");
    assert!(aiden_providers::codex_auth_failure::is_codex_authentication_failure(&refused.message));
}
