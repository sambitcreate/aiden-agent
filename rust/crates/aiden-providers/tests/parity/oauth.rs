//! Rust-only: Pi's account sign-ins (`auth/oauth/*.js` in the pinned dependency), each driven
//! through an [`AuthHost`] like the window's or the terminal's. The token servers are fakes and
//! the browser's redirect arrives on a loopback port; nothing reaches a provider.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_providers::auth_flow::{AuthEvent, AuthFailure, AuthHost, AuthInteraction, AuthPrompt, AuthPromptKind};
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse};
use aiden_providers::oauth::{ProviderOAuth, login_label, offers_login};
use aiden_providers::pi_remote_catalog::{CancelToken, Credential, RefreshModelsContext};
use url::{Url, form_urlencoded};

use crate::support::FakeFetch;

const NOW: i64 = 1_767_225_600_000;
const DEVICE: &str = "AAAAAAAA-1111-4111-8111-111111111111";
/// Appears in every fake server's error text, and must never appear in ours.
const LEAK: &str = "secret-from-the-server";

type Answer = dyn Fn(&AuthPrompt) -> Option<String> + Send + Sync;
type Browser = dyn Fn(Url) + Send + Sync;

/// The person: answers prompts, and follows the sign-in page in a "browser".
struct Person {
    cancel: CancelToken,
    answer: Box<Answer>,
    browser: Arc<Browser>,
    events: Mutex<Vec<AuthEvent>>,
    prompts: Mutex<Vec<AuthPrompt>>,
}

impl AuthHost for Person {
    fn signal(&self) -> CancelToken {
        self.cancel.clone()
    }
    fn prompt(&self, prompt: &AuthPrompt) -> Result<String, AuthFailure> {
        self.prompts.lock().unwrap().push(prompt.clone());
        if let Some(answer) = (self.answer)(prompt) {
            return Ok(answer);
        }
        // Left unanswered: the prompt is withdrawn, or the whole sign-in ends.
        while !self.cancel.is_aborted() && !prompt.signal.as_ref().is_some_and(CancelToken::is_aborted) {
            std::thread::park_timeout(Duration::from_millis(1));
        }
        Err(AuthFailure::named("AbortError", "withdrawn"))
    }
    fn notify(&self, event: AuthEvent) -> Result<(), AuthFailure> {
        if let AuthEvent::AuthUrl { url, .. } = &event {
            let (browser, url) = (Arc::clone(&self.browser), Url::parse(url).unwrap());
            std::thread::spawn(move || browser(url));
        }
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

impl Person {
    fn new(answer: impl Fn(&AuthPrompt) -> Option<String> + Send + Sync + 'static) -> Self {
        Self {
            cancel: CancelToken::new(),
            answer: Box::new(answer),
            browser: Arc::new(|_| {}),
            events: Mutex::default(),
            prompts: Mutex::default(),
        }
    }

    /// Chooses `method`, and leaves every other prompt to the browser.
    fn with_browser(method: &'static str, browser: impl Fn(Url) + Send + Sync + 'static) -> Self {
        let answer =
            move |prompt: &AuthPrompt| matches!(prompt.kind, AuthPromptKind::Select(_)).then(|| method.to_owned());
        Self { browser: Arc::new(browser), ..Self::new(answer) }
    }

    fn sign_in(self, oauth: &ProviderOAuth, provider: &str) -> (Result<Credential, String>, Arc<Self>) {
        let person = Arc::new(self);
        let outcome = oauth.login(provider, &AuthInteraction::new(Arc::clone(&person) as Arc<dyn AuthHost>));
        (outcome.map_err(|failure| failure.message), person)
    }

    fn progress(&self) -> Vec<String> {
        let events = self.events.lock().unwrap();
        events
            .iter()
            .filter_map(|event| match event {
                AuthEvent::Progress { message } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    /// The code, page, interval and lifetime of the device code it was shown.
    fn device(&self) -> (String, String, Option<f64>, Option<f64>) {
        let events = self.events.lock().unwrap();
        let shown = events.iter().find_map(|event| match event {
            AuthEvent::DeviceCode { user_code, verification_uri, interval_seconds, expires_in_seconds } => {
                Some((user_code.clone(), verification_uri.clone(), *interval_seconds, *expires_in_seconds))
            }
            _ => None,
        });
        shown.unwrap()
    }
}

fn answer(status: u16, body: &Value) -> Result<FetchResponse, FetchError> {
    Ok(FetchResponse::json(status, &aiden_json::to_string(body)))
}

/// Answers the requests in order; one more than expected fails the sign-in.
fn script(answers: Vec<(u16, Value)>) -> FakeFetch {
    let answers = Mutex::new(answers.into_iter());
    FakeFetch::new(move |_| match answers.lock().unwrap().next() {
        Some((status, body)) => answer(status, &body),
        None => Err(FetchError::Transport("unexpected request".to_owned())),
    })
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The sign-ins over `fetch`, on a clock that only their own waits move.
fn oauth_waiting(fetch: &FakeFetch, env: &EnvSnapshot) -> (ProviderOAuth, Arc<Mutex<Vec<u64>>>) {
    let (now, waits) = (Arc::new(AtomicI64::new(NOW)), Arc::new(Mutex::new(Vec::new())));
    let (clock, waited) = (Arc::clone(&now), Arc::clone(&waits));
    let mut oauth = ProviderOAuth::new(env, Arc::new(|| Ok(DEVICE.to_owned())));
    oauth.http = Arc::new(fetch.clone());
    oauth.callback_port = Some(free_port());
    oauth.now_ms = Arc::new(move || now.load(SeqCst));
    oauth.pause = Arc::new(move |time: Duration, _: &CancelToken| {
        let time = u64::try_from(time.as_millis()).unwrap();
        waited.lock().unwrap().push(time);
        clock.fetch_add(i64::try_from(time).unwrap(), SeqCst);
    });
    (oauth, waits)
}

fn oauth(fetch: &FakeFetch) -> ProviderOAuth {
    oauth_waiting(fetch, &EnvSnapshot::empty()).0
}

fn seen(fetch: &FakeFetch) -> Vec<FetchRequest> {
    fetch.requests.lock().unwrap().clone()
}

fn header(request: &FetchRequest, name: &str) -> String {
    let found = request.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value.clone()).unwrap_or_default()
}

fn form(request: &FetchRequest) -> Vec<(String, String)> {
    form_urlencoded::parse(request.body.as_deref().unwrap_or_default().as_bytes()).into_owned().collect()
}

fn pairs(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

fn body(request: &FetchRequest) -> Value {
    aiden_json::parse(request.body.as_deref().unwrap()).unwrap()
}

fn text(value: &Value, name: &str) -> String {
    value.get(name).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn query(url: &Url, name: &str) -> String {
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// The provider sending the browser back to `redirect_uri` on `port`; returns the page.
fn redirect(port: u16, redirect_uri: &str, fields: &[(&str, &str)]) -> String {
    let path = Url::parse(redirect_uri).unwrap().path().to_owned();
    let query = form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(socket, "GET {path}?{query} HTTP/1.1\r\nhost: localhost\r\n\r\n").unwrap();
    let mut page = String::new();
    socket.read_to_string(&mut page).unwrap();
    page
}

/// The PKCE challenge belongs to `verifier`.
fn assert_pkce(challenge: &str, verifier: &str) {
    assert!(verifier.len() >= 43, "{verifier}");
    let digest = aiden_fs::sha256::sha256(verifier.as_bytes());
    let bits: String = digest.iter().map(|byte| format!("{byte:08b}")).collect();
    let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let expected: String = (0..bits.len())
        .step_by(6)
        .map(|at| {
            let six = format!("{:0<6}", &bits[at..bits.len().min(at + 6)]);
            char::from(digits[usize::from_str_radix(&six, 2).unwrap()])
        })
        .collect();
    assert_eq!(challenge, expected);
}

fn credential(access: &str, refresh: &str, expires: i64) -> Credential {
    json!({ "type": "oauth", "access": access, "refresh": refresh, "expires": expires as f64 })
}

#[test]
fn every_built_in_with_an_account_sign_in_has_one_and_its_own_label() {
    for provider in aiden_pi_ai::catalog_generated::BUILTIN_PROVIDERS {
        let offered = provider.oauth_login && provider.id != "openai-codex";
        assert_eq!(offers_login(provider.id), offered, "{}", provider.id);
    }
    assert_eq!(login_label("openai"), Some("Sign in with ChatGPT"));
    assert_eq!(login_label("xai"), Some("Sign in with SuperGrok or X Premium"));
    let oauth = oauth(&script(vec![]));
    assert!(oauth.auth("groq").is_none());
    let (refused, _) = Person::new(|_| None).sign_in(&oauth, "groq");
    assert!(refused.is_err());
}

#[test]
fn claude_signs_in_through_the_browser_and_exchanges_its_code_with_pkce() {
    let tokens = json!({ "access_token": "sk-ant-oat-1", "refresh_token": "rt-1", "expires_in": 28_800 });
    let fetch = script(vec![(200, tokens)]);
    let oauth = oauth(&fetch);
    let port = oauth.callback_port.unwrap();
    let page = Arc::new(Mutex::new(None));
    let opened = Arc::clone(&page);
    let person = Person::with_browser("browser", move |url| {
        let (uri, state) = (query(&url, "redirect_uri"), query(&url, "state"));
        let forged = redirect(port, &uri, &[("code", "stolen"), ("state", "other")]);
        assert!(forged.contains("State mismatch."), "{forged}");
        let done = redirect(port, &uri, &[("code", "code 1"), ("state", &state)]);
        assert!(done.starts_with("HTTP/1.1 200") && done.contains("Your Anthropic account is connected"), "{done}");
        *opened.lock().unwrap() = Some(url);
    });
    let (outcome, person) = person.sign_in(&oauth, "anthropic");
    assert_eq!(outcome, Ok(credential("sk-ant-oat-1", "rt-1", NOW + 28_800_000 - 300_000)));
    assert_eq!(person.progress(), ["Exchanging authorization code for tokens..."]);

    let requests = seen(&fetch);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://platform.claude.com/v1/oauth/token");
    let sent = body(&requests[0]);
    let redirect_uri = format!("http://localhost:{port}/callback");
    assert_eq!(text(&sent, "grant_type"), "authorization_code");
    assert_eq!(text(&sent, "code"), "code 1");
    assert_eq!(text(&sent, "redirect_uri"), redirect_uri);
    let page = loop {
        if let Some(page) = page.lock().unwrap().take() {
            break page;
        }
        std::thread::park_timeout(Duration::from_millis(1));
    };
    assert_eq!(&page[..url::Position::AfterPath], "https://claude.ai/oauth/authorize");
    assert_eq!(query(&page, "redirect_uri"), redirect_uri);
    assert_eq!(
        query(&page, "scope"),
        "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload"
    );
    assert_eq!(query(&page, "state"), text(&sent, "code_verifier"));
    assert_eq!(query(&page, "client_id"), text(&sent, "client_id"));
    assert_pkce(&query(&page, "code_challenge"), &text(&sent, "code_verifier"));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the port is released");
}

#[test]
fn claude_takes_a_pasted_code_and_refuses_one_of_another_sign_in() {
    let tokens = json!({ "access_token": "a", "refresh_token": "r", "expires_in": 3_600 });
    let copy_code = |pasted: &'static str| {
        move |prompt: &AuthPrompt| match prompt.kind {
            AuthPromptKind::Select(_) => Some("copy_code".to_owned()),
            _ => Some(pasted.to_owned()),
        }
    };
    let fetch = script(vec![(200, tokens.clone())]);
    let (outcome, person) = Person::new(copy_code("shown")).sign_in(&oauth(&fetch), "anthropic");
    assert_eq!(outcome, Ok(credential("a", "r", NOW + 3_300_000)));
    let sent = body(&seen(&fetch)[0]);
    assert_eq!(text(&sent, "code"), "shown");
    assert_eq!(text(&sent, "redirect_uri"), "https://platform.claude.com/oauth/code/callback");
    assert_eq!(person.prompts.lock().unwrap()[1].placeholder.as_deref(), Some("code#state"));

    for (pasted, expected) in [("shown#other", "OAuth state mismatch"), (" ", "Missing authorization code")] {
        let fetch = script(vec![(200, tokens.clone())]);
        let (outcome, _) = Person::new(copy_code(pasted)).sign_in(&oauth(&fetch), "anthropic");
        assert_eq!(outcome, Err(expected.to_owned()));
        assert!(fetch.urls().is_empty());
    }
}

#[test]
fn claude_falls_back_to_a_free_port_when_its_own_is_taken() {
    let fetch = script(vec![(200, json!({ "access_token": "a", "refresh_token": "r", "expires_in": 3_600 }))]);
    let mut oauth = oauth(&fetch);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    oauth.callback_port = Some(port);
    let person = Person::with_browser("browser", move |url| {
        let uri = query(&url, "redirect_uri");
        let other = Url::parse(&uri).unwrap().port().unwrap();
        assert_ne!(other, port);
        redirect(other, &uri, &[("code", "c"), ("state", &query(&url, "state"))]);
    });
    assert!(person.sign_in(&oauth, "anthropic").0.is_ok());
}

#[test]
fn an_expired_claude_sign_in_is_refreshed_and_keeps_a_token_that_was_not_rotated() {
    let fetch = script(vec![
        (200, json!({ "access_token": "new", "refresh_token": "rt-2", "expires_in": 3_600 })),
        (200, json!({ "access_token": "newer", "expires_in": 3_600 })),
        (400, json!({ "error": "invalid_grant", "error_description": LEAK })),
        (200, json!({ "access_token": LEAK })),
    ]);
    let oauth = oauth(&fetch);
    let old = credential("old", "rt-1", 0);
    assert_eq!(oauth.refresh("anthropic", &old).unwrap(), credential("new", "rt-2", NOW + 3_300_000));
    assert_eq!(oauth.refresh("anthropic", &old).unwrap(), credential("newer", "rt-1", NOW + 3_300_000));
    let sent = body(&seen(&fetch)[0]);
    assert_eq!((text(&sent, "grant_type"), text(&sent, "refresh_token")), ("refresh_token".into(), "rt-1".into()));
    let refused = oauth.refresh("anthropic", &old).unwrap_err().message;
    assert_eq!(refused, "Anthropic token refresh failed with status 400: invalid_grant");
    let broken = oauth.refresh("anthropic", &old).unwrap_err().message;
    assert_eq!(broken, "Anthropic token refresh response is missing fields");
}

fn openai_tokens(scope: &str) -> Value {
    json!({ "access_token": "at", "refresh_token": "rt", "id_token": "id", "expires_in": 600, "scope": scope })
}

const OPENAI_SCOPE: &str = "openid resource.invoke chatgpt.tokens.use.direct";

#[test]
fn chatgpt_registers_this_installation_and_exchanges_with_the_client_it_was_given() {
    let fetch = script(vec![(200, openai_tokens(OPENAI_SCOPE))]);
    let oauth = oauth(&fetch);
    let port = oauth.callback_port.unwrap();
    let person = Person::with_browser("", move |url| {
        assert_eq!(&url[..url::Position::AfterPath], "https://auth.openai.com/api/accounts/authorize");
        for (name, value) in [
            ("client_id", "dynamic_agent_client"),
            ("agent_name_hint", "Aiden Agent"),
            ("ext_agent_host_id", "urn:uuid:aaaaaaaa-1111-4111-8111-111111111111"),
            ("redirect_uri", "http://127.0.0.1:1455/auth/callback"),
            ("resource", "https://api.openai.com/v1"),
            ("scope", "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"),
        ] {
            assert_eq!(query(&url, name), value, "{name}");
        }
        assert!(!query(&url, "nonce").is_empty() && query(&url, "nonce") != query(&url, "state"));
        let (uri, state) = (query(&url, "redirect_uri"), query(&url, "state"));
        // A redirect without the issued client cannot be used, but the right one may still come.
        let unregistered = redirect(port, &uri, &[("code", "c"), ("state", &state)]);
        assert!(unregistered.starts_with("HTTP/1.1 400"), "{unregistered}");
        let done = redirect(port, &uri, &[("code", "c"), ("state", &state), ("client_id", "issued")]);
        assert!(done.contains("Your ChatGPT account is connected to Aiden Agent."), "{done}");
    });
    let (outcome, _) = person.sign_in(&oauth, "openai");
    let mut expected = credential("at", "rt", NOW + 420_000);
    let fields = expected.as_object_mut().unwrap();
    fields.insert("clientId", Value::from("issued"));
    fields.insert("scopes", json!(["openid", "resource.invoke", "chatgpt.tokens.use.direct"]));
    assert_eq!(outcome, Ok(expected.clone()));
    let request = &seen(&fetch)[0];
    assert_eq!(request.url, "https://auth.openai.com/api/accounts/oauth/token");
    assert_eq!(form(request)[1], ("client_id".to_owned(), "issued".to_owned()));

    // Later refreshes use the same client, and a credential without one cannot be refreshed.
    fetch.set(|_| answer(200, &openai_tokens(OPENAI_SCOPE)));
    assert_eq!(oauth.refresh("openai", &expected).unwrap(), expected);
    let fields = [
        ("grant_type", "refresh_token"),
        ("client_id", "issued"),
        ("refresh_token", "rt"),
        ("resource", "https://api.openai.com/v1"),
    ];
    assert_eq!(form(&seen(&fetch)[1]), pairs(&fields));
    let error = oauth.refresh("openai", &credential("at", "rt", 0)).unwrap_err().message;
    assert!(error.contains("reconnect ChatGPT"), "{error}");
}

#[test]
fn chatgpt_needs_an_installation_id_its_port_and_a_token_that_may_be_used_directly() {
    let fetch = script(vec![]);
    let mut nameless = oauth(&fetch);
    nameless.device_id = Arc::new(|| Ok("not-a-uuid".to_owned()));
    let (outcome, person) = Person::new(|_| None).sign_in(&nameless, "openai");
    assert_eq!(outcome, Err("Sign in with ChatGPT requires a device ID (UUID) for this installation".to_owned()));
    assert!(person.events.lock().unwrap().is_empty());

    let mut busy = oauth(&fetch);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    busy.callback_port = Some(taken.local_addr().unwrap().port());
    let interaction = AuthInteraction::new(Arc::new(Person::new(|_| None)));
    let failure = busy.login("openai", &interaction).unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("EADDRINUSE"));

    for (tokens, expected) in [
        (openai_tokens("openid"), "OpenAI OAuth grant did not include chatgpt.tokens.use.direct"),
        (json!({ "access_token": LEAK }), "OpenAI OAuth token response did not contain an ID token"),
    ] {
        let fetch = script(vec![(200, tokens)]);
        let oauth = oauth(&fetch);
        let port = oauth.callback_port.unwrap();
        let person = Person::with_browser("", move |url| {
            let state = query(&url, "state");
            let uri = query(&url, "redirect_uri");
            redirect(port, &uri, &[("code", "c"), ("state", &state), ("client_id", "issued")]);
        });
        assert_eq!(person.sign_in(&oauth, "openai").0, Err(expected.to_owned()));
    }
}

#[test]
fn chatgpt_takes_only_the_whole_callback_url_when_pasted() {
    for (pasted, expected) in [
        ("code#state", "Paste the full callback URL from the browser"),
        (
            "http://127.0.0.1:1455/other?code=c",
            "The pasted callback URL must start with http://127.0.0.1:1455/auth/callback",
        ),
        ("http://127.0.0.1:1455/auth/callback?code=c&state=other&client_id=i", "OAuth state mismatch"),
        ("http://127.0.0.1:1455/auth/callback?error=access_denied", "ChatGPT authorization failed"),
    ] {
        let fetch = script(vec![]);
        let (outcome, _) = Person::new(move |_| Some(pasted.to_owned())).sign_in(&oauth(&fetch), "openai");
        assert_eq!(outcome, Err(expected.to_owned()), "{pasted}");
        assert!(fetch.urls().is_empty());
    }
}

/// `getUrls`-style callback of OpenRouter, whose address is in the authorize page.
fn openrouter_browser(expect: &'static str) -> impl Fn(Url) + Send + Sync {
    move |url| {
        assert_eq!(&url[..url::Position::AfterPath], "https://openrouter.ai/auth");
        let uri = query(&url, "callback_url");
        let port = Url::parse(&uri).unwrap().port().unwrap();
        let page = redirect(port, &uri, &[("code", "c")]);
        assert!(page.contains(expect), "{page}");
    }
}

#[test]
fn openrouter_trades_its_code_for_a_lasting_key_before_the_browser_hears_how_it_went() {
    let fetch = script(vec![(200, json!({ "key": "sk-or-1" }))]);
    let person = Person::with_browser("", openrouter_browser("Your OpenRouter account is connected"));
    let signed_in = credential("sk-or-1", "", 9_007_199_254_740_991);
    let oauth = oauth(&fetch);
    assert_eq!(person.sign_in(&oauth, "openrouter").0, Ok(signed_in.clone()));
    let request = &seen(&fetch)[0];
    assert_eq!(request.url, "https://openrouter.ai/api/v1/auth/keys");
    assert_eq!(text(&body(request), "code_challenge_method"), "S256");
    assert_eq!(oauth.refresh("openrouter", &signed_in).unwrap(), signed_in);

    let fetch = script(vec![(403, json!({ "error": { "message": LEAK, "code": 403 } }))]);
    let person = Person::with_browser("", openrouter_browser("OpenRouter sign-in failed."));
    let (outcome, _) = person.sign_in(&self::oauth(&fetch), "openrouter");
    assert_eq!(outcome, Err("OpenRouter OAuth key exchange failed (HTTP 403)".to_owned()));
}

#[test]
fn openrouter_takes_a_pasted_code() {
    let fetch = script(vec![(200, json!({ "key": "sk-or-1" }))]);
    let person = Person::new(|_| Some("http://127.0.0.1:9/oauth/callback/x?code=pasted".to_owned()));
    let (outcome, person) = person.sign_in(&oauth(&fetch), "openrouter");
    assert!(outcome.is_ok());
    assert_eq!(text(&body(&seen(&fetch)[0]), "code"), "pasted");
    assert_eq!(person.progress().last().unwrap(), "Exchanging authorization code for an API key...");
}

fn device_code(expires_in: i64) -> Value {
    json!({ "device_code": "dc", "user_code": "AB-12", "verification_uri": "https://sign.in/device",
        "verification_uri_complete": "https://sign.in/device?code=AB-12", "interval": 2, "expires_in": expires_in })
}

fn pending(error: &str) -> Value {
    json!({ "error": error, "error_description": LEAK })
}

#[test]
fn radius_signs_in_on_the_page_its_gateway_names() {
    let tokens = json!({ "access_token": "a", "refresh_token": "r", "expires_in": 3_600, "scope": "gateway" });
    let discovery = json!({ "authorizationEndpoint": "https://radius.example/authorize?old=1" });
    let fetch = script(vec![(200, discovery), (200, tokens)]);
    let oauth = oauth(&fetch);
    let port = oauth.callback_port.unwrap();
    let person = Person::with_browser("browser", move |url| {
        assert_eq!(&url[..url::Position::AfterPath], "https://radius.example/authorize");
        assert_eq!((query(&url, "old"), query(&url, "handoff")), (String::new(), "url".to_owned()));
        let uri = query(&url, "redirect_uri");
        assert_eq!(uri, "http://127.0.0.1:1456/oauth/callback");
        let page = redirect(port, &uri, &[("code", "c"), ("state", &query(&url, "state"))]);
        assert!(page.contains("Your Radius account is connected"), "{page}");
    });
    let (outcome, person) = person.sign_in(&oauth, "radius");
    let mut expected = credential("a", "r", NOW + 3_540_000);
    expected.as_object_mut().unwrap().insert("scope", Value::from("gateway"));
    assert_eq!(outcome, Ok(expected));
    assert_eq!(person.prompts.lock().unwrap().len(), 1, "the browser is the only way back");
    assert_eq!(fetch.urls(), ["https://radius.pi.dev/v1/oauth", "https://radius.pi.dev/v1/oauth/token"]);
}

#[test]
fn radius_signs_in_with_a_device_code_and_says_why_it_ended() {
    let tokens = json!({ "access_token": "a", "refresh_token": "r", "expires_in": 3_600 });
    let choose = |_: &AuthPrompt| Some("device-code".to_owned());
    let fetch = script(vec![
        (200, device_code(600)),
        (400, pending("authorization_pending")),
        (400, pending("slow_down")),
        (200, tokens),
    ]);
    let (oauth, waits) = oauth_waiting(&fetch, &EnvSnapshot::empty());
    let (outcome, person) = Person::new(choose).sign_in(&oauth, "radius");
    assert_eq!(outcome, Ok(credential("a", "r", NOW + 9_000 + 3_540_000)));
    // It asks at once, then every two seconds, then five more after `slow_down`.
    assert_eq!(*waits.lock().unwrap(), [2_000, 7_000]);
    assert_eq!(person.device(), ("AB-12".into(), "https://sign.in/device".into(), Some(2.0), Some(600.0)));
    for (error, expected) in [
        ("expired_token", "Device authorization expired."),
        ("access_denied", "Device authorization was denied."),
        ("server_error", "Radius OAuth token request failed: server_error"),
        ("Not a code", "Radius OAuth token request failed: 400"),
    ] {
        let fetch = script(vec![(200, device_code(600)), (400, pending(error))]);
        let (outcome, _) = Person::new(choose).sign_in(&self::oauth(&fetch), "radius");
        assert_eq!(outcome, Err(expected.to_owned()));
    }
}

#[test]
fn grok_waits_for_the_code_to_be_entered_and_keeps_a_token_that_was_not_rotated() {
    let fetch = script(vec![
        (200, device_code(600)),
        (400, pending("authorization_pending")),
        (400, json!({ "error": "slow_down", "interval": 9 })),
        (200, json!({ "access_token": "a", "refresh_token": "r" })),
        (200, json!({ "access_token": "b", "expires_in": 600 })),
        (400, pending("invalid_grant")),
    ]);
    let (oauth, waits) = oauth_waiting(&fetch, &EnvSnapshot::empty());
    let (outcome, person) = Person::new(|_| None).sign_in(&oauth, "xai");
    let now = NOW + 13_000;
    let signed_in = credential("a", "r", now + 3_300_000);
    assert_eq!(outcome, Ok(signed_in.clone()));
    assert_eq!(*waits.lock().unwrap(), [2_000, 2_000, 9_000]);
    assert_eq!(person.device().1, "https://sign.in/device?code=AB-12");
    let requests = seen(&fetch);
    assert_eq!(requests[0].url, "https://auth.x.ai/oauth2/device/code");
    assert_eq!(form(&requests[0])[2], ("referrer".to_owned(), "pi".to_owned()));
    assert_eq!(oauth.refresh("xai", &signed_in).unwrap(), credential("b", "r", now + 300_000));
    let error = oauth.refresh("xai", &signed_in).unwrap_err().message;
    assert_eq!(error, "xAI OAuth token refresh failed (HTTP 400): invalid_grant");

    let mut unsafe_page = device_code(600);
    unsafe_page.as_object_mut().unwrap().insert("verification_uri", Value::from("http://sign.in"));
    let (outcome, _) = Person::new(|_| None).sign_in(&self::oauth(&script(vec![(200, unsafe_page)])), "xai");
    assert_eq!(outcome, Err("Untrusted verification URI in xAI OAuth response".to_owned()));
}

#[test]
fn a_device_code_that_nobody_enters_expires() {
    let answers = vec![(200, device_code(3)), (400, pending("slow_down")), (400, pending("slow_down"))];
    let (outcome, _) = Person::new(|_| None).sign_in(&oauth(&script(answers)), "xai");
    assert!(outcome.unwrap_err().starts_with("Device flow timed out after one or more slow_down responses."));
}

#[test]
fn kimi_opens_the_page_with_the_code_filled_in_and_authorizes_with_a_header() {
    let tokens = json!({ "access_token": "a", "refresh_token": "r", "expires_in": 900 });
    let fetch = script(vec![(200, device_code(600)), (200, tokens)]);
    let env = EnvSnapshot::from_pairs([("KIMI_CODE_OAUTH_HOST", "https://kimi.test//")]);
    let (oauth, _) = oauth_waiting(&fetch, &env);
    let (outcome, person) = Person::new(|_| None).sign_in(&oauth, "kimi-coding");
    let signed_in = credential("a", "r", NOW + 2_000 + 900_000);
    assert_eq!(outcome, Ok(signed_in.clone()));
    assert_eq!(person.device().1, "https://sign.in/device?code=AB-12");
    assert_eq!(fetch.urls(), ["https://kimi.test/api/oauth/device_authorization", "https://kimi.test/api/oauth/token"]);
    let auth = oauth.auth("kimi-coding").unwrap();
    assert_eq!((auth.to_auth)(&signed_in).unwrap(), json!({ "headers": { "Authorization": "Bearer a" } }));
}

#[test]
fn a_kimi_refresh_waits_out_a_busy_server_but_not_a_refused_token() {
    let old = credential("a", "r", 0);
    let tokens = json!({ "access_token": "b", "refresh_token": "s", "expires_in": 900 });
    let fetch = script(vec![(503, json!({})), (429, json!({})), (200, tokens)]);
    let (oauth, waits) = oauth_waiting(&fetch, &EnvSnapshot::empty());
    assert_eq!(oauth.refresh("kimi-coding", &old).unwrap(), credential("b", "s", NOW + 3_000 + 900_000));
    assert_eq!(*waits.lock().unwrap(), [1_000, 2_000]);

    for (status, error) in [(401, "nope"), (400, "invalid_grant")] {
        let fetch = script(vec![(status, pending(error))]);
        let error = self::oauth(&fetch).refresh("kimi-coding", &old).unwrap_err().message;
        assert_eq!(error, format!("Kimi Code token refresh unauthorized (status {status})"));
    }
    let (oauth, waits) = oauth_waiting(&script(vec![]), &EnvSnapshot::empty());
    assert_eq!(oauth.refresh("kimi-coding", &old).unwrap_err().message, "fetch failed");
    assert_eq!(*waits.lock().unwrap(), [1_000, 2_000, 4_000]);
}

#[test]
fn a_refresh_ends_at_its_limit_whatever_the_server_does() {
    let old = credential("a", "r", 0);
    let app = ProviderOAuth::new(&EnvSnapshot::empty(), Arc::new(|| Ok(DEVICE.to_owned())));
    assert_eq!(app.refresh_limit, Duration::from_secs(15), "refreshStoredOAuthCredential's AbortSignal.timeout");

    // The server takes the request and never answers it.
    let (_open, never) = std::sync::mpsc::channel::<()>();
    let never = Mutex::new(never);
    let silent = FakeFetch::new(move |_| {
        never.lock().unwrap().recv().ok();
        Err(FetchError::Transport("closed".to_owned()))
    });
    let limited = |fetch: &FakeFetch| {
        let mut oauth = oauth(fetch);
        oauth.refresh_limit = Duration::from_millis(50);
        oauth
    };
    for provider in ["anthropic", "github-copilot", "kimi-coding", "meta", "openai", "radius", "xai"] {
        let mut old = old.clone();
        old.as_object_mut().unwrap().insert("clientId", Value::from("issued"));
        assert_eq!(
            limited(&silent).refresh(provider, &old).unwrap_err().message,
            "The request timed out.",
            "{provider}"
        );
    }

    // The server is always busy: the limit ends the wait before the next try as well.
    let busy = FakeFetch::new(|_| answer(503, &json!({})));
    let mut waiting = limited(&busy);
    waiting.pause = Arc::clone(&app.pause);
    assert_eq!(waiting.refresh("kimi-coding", &old).unwrap_err().message, "The request timed out.");
    assert_eq!(busy.urls().len(), 1, "a pause of one second does not outlast the limit");
}

#[test]
fn meta_keeps_the_identity_token_and_mints_the_key_again_when_it_expires() {
    let fetch = script(vec![
        (200, device_code(600)),
        (200, json!({ "access_token": "identity" })),
        (200, json!({ "api_key": "key-1" })),
        (200, json!({ "api_key": "key-2" })),
        (401, json!({ "detail": LEAK })),
        (200, json!({ "action_url": "https://meta.ai/setup" })),
        (200, json!({ "action_url": "file:///etc/passwd" })),
    ]);
    let (oauth, _) = oauth_waiting(&fetch, &EnvSnapshot::empty());
    let (outcome, person) = Person::new(|_| None).sign_in(&oauth, "meta");
    let day = 24 * 60 * 60 * 1_000;
    let signed_in = credential("key-1", "identity", NOW + 2_000 + day);
    assert_eq!(outcome, Ok(signed_in.clone()));
    assert_eq!(person.progress(), ["Enabling Meta Model API access..."]);
    let mint = &seen(&fetch)[2];
    assert_eq!(mint.url, "https://api.meta.ai/muse-code/key");
    assert_eq!(header(mint, "authorization"), "Bearer identity");
    assert_eq!(header(mint, "x-api-version"), "1.0.0");
    assert_eq!(oauth.refresh("meta", &signed_in).unwrap(), credential("key-2", "identity", NOW + 2_000 + day));
    let expired = oauth.refresh("meta", &signed_in).unwrap_err().message;
    assert_eq!(expired, "Meta session expired (status 401). Sign in to Meta again.");
    // Pi meta.js:141-142: the message ends with the setup page, when it is a web page.
    let unfinished = || oauth.refresh("meta", &signed_in).unwrap_err().message;
    assert_eq!(unfinished(), "Meta did not issue an API key. Complete setup at https://meta.ai/setup");
    assert_eq!(unfinished(), "Meta did not issue an API key.");
}

fn copilot_model(id: &str, picker: bool, policy: &str) -> Value {
    json!({ "id": id, "model_picker_enabled": picker, "policy": { "state": policy },
        "capabilities": { "type": "chat", "supports": { "tool_calls": true } } })
}

const COPILOT_TOKEN: &str = "tid=1;exp=2;proxy-ep=proxy.business.githubcopilot.com;x=y";

#[test]
fn copilot_signs_in_lists_the_accounts_models_and_switches_on_what_it_can() {
    let pinned: Vec<String> =
        aiden_pi_ai::catalog::pinned_models("github-copilot").into_iter().map(|model| model.id).collect();
    let [ready, off, refused, busy, never, ..] = pinned.as_slice() else { panic!("too few models: {pinned:?}") };
    let mut no_tools = copilot_model("no-tools", true, "enabled");
    no_tools.as_object_mut().unwrap().insert("capabilities", json!({ "supports": { "tool_calls": false } }));
    let classifier = json!({ "id": "decides", "capabilities": { "type": "decisions" } });
    let models = json!({ "data": [
        copilot_model(ready, true, "enabled"),
        copilot_model("blocked", true, "disabled"),
        copilot_model("hidden", false, "enabled"),
        copilot_model(off, true, "unconfigured"),
        copilot_model("unknown-to-aiden", true, "unconfigured"),
        copilot_model(refused, true, "unconfigured"),
        copilot_model(busy, true, "unconfigured"),
        copilot_model(never, true, "unconfigured"),
        no_tools,
        classifier,
    ] });
    let (off_url, refused_url, busy_url) =
        (format!("/models/{off}/policy"), format!("/models/{refused}/policy"), format!("/models/{busy}/policy"));
    let asked = AtomicI64::new(0);
    let fetch = FakeFetch::new(move |request| match request.url.as_str() {
        "https://github.com/login/device/code" => answer(200, &device_code(900)),
        "https://github.com/login/oauth/access_token" => match asked.fetch_add(1, SeqCst) {
            0 => answer(200, &json!({ "error": "authorization_pending" })),
            1 => answer(200, &json!({ "error": "slow_down", "interval": 7 })),
            _ => answer(200, &json!({ "access_token": "gho_1" })),
        },
        "https://api.github.com/copilot_internal/v2/token" => {
            answer(200, &json!({ "token": COPILOT_TOKEN, "expires_at": 2_000_000_000 }))
        }
        "https://api.business.githubcopilot.com/models" => answer(200, &models),
        url if url.ends_with(&off_url) => answer(200, &json!({})),
        url if url.ends_with(&refused_url) => answer(403, &json!({})),
        url if url.ends_with(&busy_url) => answer(429, &json!({})),
        url => Err(FetchError::Transport(url.to_owned())),
    });
    let (oauth, waits) = oauth_waiting(&fetch, &EnvSnapshot::empty());
    // Blank means github.com.
    let (outcome, person) = Person::new(|_| Some(String::new())).sign_in(&oauth, "github-copilot");
    let mut expected = credential(COPILOT_TOKEN, "gho_1", 2_000_000_000_000 - 300_000);
    let listed: Vec<Value> = [ready.as_str(), off, "unknown-to-aiden", refused, busy, never].map(Value::from).to_vec();
    let fields = expected.as_object_mut().unwrap();
    fields.insert("availableModelIds", Value::Array(listed));
    fields.insert("availableClassifierModelIds", json!(["decides"]));
    assert_eq!(outcome, Ok(expected.clone()));
    assert_eq!(person.progress(), ["Enabling models..."]);
    // The device code's own waits, then the busy server's two.
    assert_eq!(*waits.lock().unwrap(), [2_000, 2_000, 7_000, 500, 1_000]);

    let requests = seen(&fetch);
    let policies: Vec<_> = requests.iter().filter(|request| request.url.ends_with("/policy")).collect();
    assert_eq!(policies.len(), 5, "a rate limit stops the rest");
    assert_eq!(policies[0].body.as_deref(), Some("{\"state\":\"enabled\"}"));
    assert_eq!(header(policies[0], "openai-intent"), "chat-policy");
    let list = requests.iter().find(|request| request.url.ends_with("/models")).unwrap();
    assert_eq!(header(list, "authorization"), format!("Bearer {COPILOT_TOKEN}"));
    assert_eq!(header(list, "copilot-integration-id"), "vscode-chat");
    assert_eq!(header(list, "x-github-api-version"), "2026-06-01");

    let auth = oauth.auth("github-copilot").unwrap();
    assert_eq!(
        (auth.to_auth)(&expected).unwrap(),
        json!({ "apiKey": COPILOT_TOKEN, "baseUrl": "https://api.business.githubcopilot.com" })
    );
}

#[test]
fn copilot_on_github_enterprise_stays_on_the_companys_hosts_when_refreshed() {
    let fetch = FakeFetch::new(|request| match request.url.as_str() {
        "https://api.company.ghe.com/copilot_internal/v2/token" => {
            answer(200, &json!({ "token": "plain", "expires_at": 2_000_000_000 }))
        }
        "https://copilot-api.company.ghe.com/models" => {
            let classifier = json!({ "id": "new", "capabilities": { "type": "decisions" } });
            answer(200, &json!({ "data": [copilot_model("only-policy", false, "enabled"), classifier] }))
        }
        url => Err(FetchError::Transport(url.to_owned())),
    });
    let oauth = oauth(&fetch);
    let mut old = credential("old", "gho_1", 0);
    old.as_object_mut().unwrap().insert("enterpriseUrl", Value::from("https://company.ghe.com/login"));
    let refreshed = oauth.refresh("github-copilot", &old).unwrap();
    assert_eq!(text(&refreshed, "access"), "plain");
    assert_eq!(text(&refreshed, "enterpriseUrl"), "company.ghe.com");
    // Only an Individual account falls back to enabled policies when no picker flag is set.
    assert_eq!(refreshed.get("availableModelIds"), Some(&json!([])));
    assert_eq!(fetch.urls().len(), 2);
    // Electron takes a changed list of decision models for another account and stops the account's
    // Bots, so a refresh leaves it as it was.
    assert_eq!(refreshed.get("availableClassifierModelIds"), None);
    old.as_object_mut().unwrap().insert("availableClassifierModelIds", json!(["decides"]));
    let refreshed = oauth.refresh("github-copilot", &old).unwrap();
    assert_eq!(refreshed.get("availableClassifierModelIds"), Some(&json!(["decides"])));

    let (outcome, _) = Person::new(|_| Some("not a domain".to_owned())).sign_in(&oauth, "github-copilot");
    assert_eq!(outcome, Err("Invalid GitHub Enterprise URL/domain".to_owned()));
}

#[test]
fn a_servers_error_text_never_reaches_a_message() {
    let refused = json!({ "error": "invalid_request", "error_description": LEAK, "message": LEAK });
    for provider in ["github-copilot", "kimi-coding", "meta", "xai"] {
        let fetch = script(vec![(400, refused.clone())]);
        let (outcome, _) = Person::new(|_| Some(String::new())).sign_in(&oauth(&fetch), provider);
        let message = outcome.unwrap_err();
        assert!(message.contains("400") && message.ends_with(": invalid_request"), "{message}");
    }
    for provider in ["anthropic", "github-copilot", "kimi-coding", "meta", "openai", "radius", "xai"] {
        let mut old = credential("a", LEAK, 0);
        old.as_object_mut().unwrap().insert("clientId", Value::from("issued"));
        for body in [refused.clone(), json!({ "error": LEAK }), json!({ "error": { "code": LEAK } }), Value::from(LEAK)]
        {
            let fetch = script(vec![(400, body)]);
            let message = oauth(&fetch).refresh(provider, &old).unwrap_err().message;
            assert!(!message.to_lowercase().contains(LEAK), "{provider}: {message}");
        }
    }
}

#[test]
fn a_cancelled_sign_in_stops_waiting_for_the_browser_and_releases_the_port() {
    let fetch = script(vec![]);
    let oauth = oauth(&fetch);
    let port = oauth.callback_port.unwrap();
    let person = Person::with_browser("browser", |_| {});
    let cancel = person.cancel.clone();
    std::thread::spawn(move || {
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            std::thread::park_timeout(Duration::from_millis(1));
        }
        cancel.abort();
    });
    assert!(person.sign_in(&oauth, "anthropic").0.is_err());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert!(fetch.urls().is_empty());
}

#[test]
fn a_radius_account_gets_the_models_its_gateway_allows() {
    let model = |id: &str| {
        json!({ "id": id, "name": id, "reasoning": false, "input": ["text"], "contextWindow": 1000, "maxTokens": 100,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 } })
    };
    let config = |base: &str| json!({ "baseUrl": base, "models": [model("allowed"), { "id": "half" }] });
    let fetch = script(vec![
        (200, config("https://gateway.example/v1")),
        (200, config("http://gateway.example/v1")),
        (500, json!({ "error": LEAK })),
    ]);
    let oauth = oauth(&fetch);
    let load = || {
        oauth.radius_models(&RefreshModelsContext {
            credential: Some(credential("access", "rt", NOW)),
            stored: None,
            publish: &|_| Ok(true),
            allow_network: true,
            force: true,
            signal: CancelToken::new(),
        })
    };
    let models = load().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!((models[0].id.as_str(), models[0].api.as_str()), ("allowed", "pi-messages"));
    assert_eq!(models[0].base_url, "https://gateway.example/v1");
    let request = &seen(&fetch)[0];
    assert_eq!(request.url, "https://radius.pi.dev/v1/config");
    assert_eq!(header(request, "authorization"), "Bearer access");
    assert_eq!(load().unwrap_err().message, "Invalid Radius config", "the token never goes out in the clear");
    assert_eq!(load().unwrap_err().message, "Could not load the Radius config: 500");
}
