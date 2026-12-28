//! port-of: main/services/provider-auth-flow-core.test.ts

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use aiden_providers::auth_flow::{
    AUTH_DONE_CHANNEL, AUTH_ERROR_CHANNEL, AUTH_EVENT_CHANNEL, AUTH_PROMPT_CHANNEL, AuthBackend, AuthDiagnostic,
    AuthEvent, AuthFailure, AuthFlowCoordinator, AuthFlowDependencies, AuthInteraction, AuthLink, AuthOption,
    AuthOwner, AuthPrompt, AuthPromptKind, AuthResponseRequest, AuthStartRequest, AuthType, CancelOutcome,
    LogoutBackend, RemoveListener, parse_auth_response_request, parse_auth_start_request,
};
use aiden_providers::pi_remote_catalog::CancelToken;
use aiden_providers::provider_login_identity::ProviderLoginDeviceId;
use aiden_testkit::TempRoot;

/// Waits out `time` on the real clock.
fn pause(time: Duration) {
    let clock = SystemClock::new();
    while let Some(left) = time.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        std::thread::park_timeout(left);
    }
}

const PROVIDER_ID: &str = "openai-codex";
const FLOW_A: &str = "11111111-1111-4111-8111-111111111111";
const FLOW_B: &str = "22222222-2222-4222-8222-222222222222";
const PROMPT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROMPT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const WAIT: Duration = Duration::from_secs(10);
/// Long enough for a thread that should do nothing to have done something.
const SETTLE: Duration = Duration::from_millis(40);

/// ts: provider login identity is lazy, private, stable across restarts and unique per installation
#[test]
fn provider_login_identity_is_lazy_private_stable_across_restarts_and_unique_per_installation() {
    let root = TempRoot::new();
    let identity = |installation: &str| {
        let file = root.path().join(installation).join("identity");
        ProviderLoginDeviceId::new(move || file.clone())
    };
    let names = |folder: &std::path::Path| -> Vec<String> {
        let entries = std::fs::read_dir(folder).unwrap();
        entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
    };
    let first = identity("installation-a");
    assert!(names(root.path()).is_empty());
    let id = first.get().unwrap();
    let shape = regex::Regex::new("^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$").unwrap();
    assert!(shape.is_match(&id));
    assert_eq!(first.get().unwrap(), id);
    assert_eq!(identity("installation-a").get().unwrap(), id);
    let folder = root.path().join("installation-a");
    let file = folder.join("identity");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{id}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(names(&folder), ["identity"]);
    assert_ne!(identity("installation-b").get().unwrap(), id);
}

/// ts: provider login refuses corrupt, oversized and redirected identities without replacing them
#[test]
fn provider_login_refuses_corrupt_oversized_and_redirected_identities_without_replacing_them() {
    let root = TempRoot::new();
    let file = root.path().join("identity");
    let read = || {
        let file = file.clone();
        ProviderLoginDeviceId::new(move || file.clone()).get()
    };
    for invalid in ["broken".to_owned(), "x".repeat(129)] {
        std::fs::write(&file, &invalid).unwrap();
        assert!(read().unwrap_err().contains("Invalid provider login identity"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
    }
    #[cfg(unix)]
    {
        std::fs::remove_file(&file).unwrap();
        let target = root.path().join("outside");
        std::fs::write(&target, FLOW_A).unwrap();
        std::os::unix::fs::symlink(&target, &file).unwrap();
        assert!(read().is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), FLOW_A);
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct FakeOwner {
    id: i64,
    document: String,
    sent: Mutex<Vec<(String, Value)>>,
    listeners: Arc<Mutex<Vec<(usize, Listener)>>>,
    destroyed: AtomicBool,
    next: AtomicUsize,
}

impl FakeOwner {
    fn new(id: i64) -> Arc<Self> {
        Self::document(id, &format!("document-{id}"))
    }
    fn document(id: i64, document: &str) -> Arc<Self> {
        Arc::new(Self { id, document: document.to_owned(), ..Self::default() })
    }
    fn invalidate(&self) {
        let listeners: Vec<Listener> =
            self.listeners.lock().unwrap().iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener();
        }
    }
    fn destroy(&self) {
        self.destroyed.store(true, SeqCst);
        self.invalidate();
    }
    fn messages(&self, channel: &str) -> Vec<Value> {
        self.sent.lock().unwrap().iter().filter(|(name, _)| name == channel).map(|(_, value)| value.clone()).collect()
    }
    fn wait(&self, channel: &str, count: usize) -> Vec<Value> {
        until(channel, || self.messages(channel).len() >= count);
        self.messages(channel)
    }
    fn everything(&self) -> String {
        self.sent.lock().unwrap().iter().map(|(_, value)| aiden_json::to_string(value)).collect()
    }
}

impl AuthOwner for FakeOwner {
    fn id(&self) -> i64 {
        self.id
    }
    fn document_id(&self) -> String {
        self.document.clone()
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(SeqCst)
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("owner destroyed".to_owned());
        }
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> RemoveListener {
        let key = self.next.fetch_add(1, SeqCst);
        self.listeners.lock().unwrap().push((key, Arc::from(listener)));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || listeners.lock().unwrap().retain(|(other, _)| *other != key))
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let (clock, deadline) = (SystemClock::new(), WAIT);
    while !done() {
        assert!(clock.monotonic() < deadline, "Timed out waiting for {what}");
        pause(Duration::from_millis(1));
    }
}

type Login = dyn Fn(&AuthInteraction) -> Result<Value, AuthFailure> + Send + Sync;
type Commit = dyn Fn() -> Result<Option<String>, AuthFailure> + Send + Sync;
type AfterCommit = dyn Fn(&CancelToken) -> Option<String> + Send + Sync;
type Logout = dyn Fn() -> Result<(), AuthFailure> + Send + Sync;
type Snapshot = dyn Fn(bool) -> Result<Value, AuthFailure> + Send + Sync;

/// The provider side: its login is the test's; a commit configures it and a sign-out clears it.
struct FakeBackend {
    configured: AtomicBool,
    commits: AtomicUsize,
    login: Box<Login>,
    commit: Box<Commit>,
    after_commit: Box<AfterCommit>,
    logout: Box<Logout>,
    snapshot: Box<Snapshot>,
    fallback: Option<Value>,
}

fn fake(login: impl Fn(&AuthInteraction) -> Result<Value, AuthFailure> + Send + Sync + 'static) -> FakeBackend {
    FakeBackend {
        configured: AtomicBool::new(false),
        commits: AtomicUsize::new(0),
        login: Box::new(login),
        commit: Box::new(|| Ok(None)),
        after_commit: Box::new(|_| None),
        logout: Box::new(|| Ok(())),
        snapshot: Box::new(|configured| {
            Ok(json!({
                "id": PROVIDER_ID, "name": "OpenAI Codex", "authName": "OpenAI (ChatGPT Plus/Pro)",
                "configured": configured, "needsAttention": false, "models": []
            }))
        }),
        fallback: None,
    }
}

impl FakeBackend {
    fn commits(&self) -> usize {
        self.commits.load(SeqCst)
    }
}

impl LogoutBackend for FakeBackend {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        (self.snapshot)(self.configured.load(SeqCst))
    }
    fn logout(&self) -> Result<(), AuthFailure> {
        (self.logout)()?;
        self.configured.store(false, SeqCst);
        Ok(())
    }
    fn committed_fallback(&self) -> Option<Value> {
        self.fallback.clone()
    }
}

impl AuthBackend for FakeBackend {
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
        (self.login)(interaction)
    }
    fn commit_credential(&self, _: Value) -> Result<Option<String>, AuthFailure> {
        self.commits.fetch_add(1, SeqCst);
        let warning = (self.commit)()?;
        self.configured.store(true, SeqCst);
        Ok(warning)
    }
    fn after_commit(&self, signal: &CancelToken) -> Option<String> {
        (self.after_commit)(signal)
    }
}

fn ids(values: &[&str]) -> Arc<dyn Fn() -> String + Send + Sync> {
    let values: Mutex<VecDeque<String>> = Mutex::new(values.iter().map(|value| (*value).to_owned()).collect());
    Arc::new(move || values.lock().unwrap().pop_front().unwrap_or_else(|| PROMPT_A.to_owned()))
}

fn dependencies(backend: &Arc<FakeBackend>) -> AuthFlowDependencies {
    let backend = Arc::clone(backend);
    let mut dependencies =
        AuthFlowDependencies::new(move |_, _| Ok(Arc::clone(&backend) as Arc<dyn AuthBackend>), |_| Ok(()));
    dependencies.create_id = ids(&[PROMPT_A, PROMPT_B]);
    dependencies
}

struct Made {
    coordinator: AuthFlowCoordinator,
    backend: Arc<FakeBackend>,
    opened: Arc<Mutex<Vec<String>>>,
    diagnostics: Arc<Mutex<Vec<AuthDiagnostic>>>,
}

fn make(backend: FakeBackend, configure: impl FnOnce(&mut AuthFlowDependencies)) -> Made {
    let backend = Arc::new(backend);
    let (opened, diagnostics) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let mut dependencies = dependencies(&backend);
    let (pages, reports) = (Arc::clone(&opened), Arc::clone(&diagnostics));
    dependencies.open_external = Arc::new(move |url| {
        pages.lock().unwrap().push(url.to_owned());
        Ok(())
    });
    dependencies.diagnostic = Arc::new(move |event| reports.lock().unwrap().push(event));
    configure(&mut dependencies);
    Made { coordinator: AuthFlowCoordinator::new(dependencies), backend, opened, diagnostics }
}

fn logging_in(login: impl Fn(&AuthInteraction) -> Result<Value, AuthFailure> + Send + Sync + 'static) -> Made {
    make(fake(login), |_| {})
}

/// A login that only asks this, then succeeds.
fn asking(kind: AuthPromptKind, message: &'static str) -> impl Fn(&AuthInteraction) -> Result<Value, AuthFailure> {
    move |interaction| interaction.prompt(AuthPrompt::new(kind.clone(), message)).map(|_| json!({}))
}

fn request_for(flow_id: &str) -> AuthStartRequest {
    AuthStartRequest { flow_id: flow_id.to_owned(), provider_id: PROVIDER_ID.to_owned(), auth_type: AuthType::OAuth }
}

fn request() -> AuthStartRequest {
    request_for(FLOW_A)
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn answer(prompt: &Value, value: &str) -> AuthResponseRequest {
    AuthResponseRequest {
        flow_id: text(prompt, "flowId").to_owned(),
        provider_id: text(prompt, "providerId").to_owned(),
        prompt_id: text(prompt, "promptId").to_owned(),
        value: value.to_owned(),
    }
}

fn done(cancelled: bool) -> Value {
    json!({ "flowId": FLOW_A, "providerId": PROVIDER_ID, "cancelled": cancelled })
}

fn option(id: &str, label: &str) -> AuthOption {
    AuthOption { id: id.to_owned(), label: label.to_owned(), description: None }
}

fn auth_url(url: &str) -> AuthEvent {
    AuthEvent::AuthUrl { url: url.to_owned(), instructions: None }
}

/// A gate the test opens by dropping or sending on the sender.
fn gate() -> (Sender<()>, Mutex<Receiver<()>>) {
    let (open, closed) = channel();
    (open, Mutex::new(closed))
}

fn pass(gate: &Mutex<Receiver<()>>) {
    gate.lock().unwrap().recv().ok();
}

/// Starts `request` for `owner` as soon as the earlier flow has released the slot.
fn start_when_free(coordinator: &AuthFlowCoordinator, owner: &Arc<FakeOwner>, request: &AuthStartRequest) {
    until("the sign-in slot", || coordinator.start(owner.clone(), request).is_ok());
}

/// ts: browser flow forwards only prompts/events and opens the validated auth URL
#[test]
fn browser_flow_forwards_only_prompts_and_events_and_opens_the_validated_auth_url() {
    let owner = FakeOwner::new(1);
    let made = logging_in(|interaction| {
        let options = vec![option("browser", "Browser"), option("device_code", "Device code")];
        let method = interaction.prompt(AuthPrompt::new(AuthPromptKind::Select(options), "Choose a login method"))?;
        assert_eq!(method, "browser");
        interaction.notify(AuthEvent::AuthUrl {
            url: "https://auth.openai.com/oauth/authorize?state=temporary".to_owned(),
            instructions: Some("Continue in your browser.".to_owned()),
        })?;
        let manual = interaction.prompt(
            AuthPrompt::new(AuthPromptKind::ManualCode, "Paste a callback URL")
                .with_placeholder("http://localhost:1455/auth/callback"),
        )?;
        assert_eq!(manual, "callback-code");
        Ok(json!({}))
    });

    assert_eq!(made.coordinator.start(owner.clone(), &request()), Ok(()));
    let select = owner.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    assert_eq!(text(&select, "type"), "select");
    assert_eq!(
        select.get("options"),
        Some(&json!([
            { "id": "option-1", "label": "Browser login", "description": "Complete sign-in in your default browser." },
            { "id": "option-2", "label": "Device code", "description": "Use a short code on OpenAI's verification page." }
        ]))
    );
    made.coordinator.respond(owner.as_ref(), &answer(&select, "option-1")).unwrap();

    let event = owner.wait(AUTH_EVENT_CHANNEL, 1).remove(0);
    assert_eq!(text(&event, "type"), "auth_url");
    assert_eq!(*made.opened.lock().unwrap(), ["https://auth.openai.com/oauth/authorize?state=temporary"]);

    let manual = owner.wait(AUTH_PROMPT_CHANNEL, 2).remove(1);
    assert_eq!(text(&manual, "type"), "manual_code");
    made.coordinator.respond(owner.as_ref(), &answer(&manual, "callback-code")).unwrap();

    assert_eq!(owner.wait(AUTH_DONE_CHANNEL, 1), [done(false)]);
    assert!(owner.messages(AUTH_ERROR_CHANNEL).is_empty());
}

/// ts: a committed credential reports catalog refresh failure as a nonfatal warning
#[test]
fn a_committed_credential_reports_catalog_refresh_failure_as_a_nonfatal_warning() {
    let owner = FakeOwner::new(1);
    let mut backend = fake(|_| Ok(json!({ "token": "main-process-only" })));
    backend.commit = Box::new(|| Ok(Some("Credentials saved; retry catalog refresh.".to_owned())));
    let made = make(backend, |_| {});
    made.coordinator.start(owner.clone(), &request()).unwrap();
    assert_eq!(
        owner.wait(AUTH_DONE_CHANNEL, 1),
        [json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "cancelled": false,
            "warning": "Credentials saved; retry catalog refresh."
        })]
    );
    assert!(owner.messages(AUTH_ERROR_CHANNEL).is_empty());
}

/// ts: browser launch failure keeps a safe manual sign-in link available
#[test]
fn browser_launch_failure_keeps_a_safe_manual_sign_in_link_available() {
    let owner = FakeOwner::new(1);
    let (finish, finished) = gate();
    let url = "https://auth.openai.com/oauth/authorize?state=temporary";
    let backend = fake(move |interaction| {
        interaction.notify(auth_url(url))?;
        pass(&finished);
        Ok(json!({}))
    });
    let made = make(backend, |dependencies| {
        dependencies.open_external = Arc::new(|_| Err(AuthFailure::new("private operating system detail")));
    });
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let events = owner.wait(AUTH_EVENT_CHANNEL, 2);
    assert_eq!(text(&events[0], "type"), "auth_url");
    assert_eq!(
        events[1],
        json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "type": "browser_open_failed", "url": url,
            "message": "Aiden couldn't open the browser automatically. Use the sign-in link below."
        })
    );
    assert!(!owner.everything().contains("private operating system detail"));
    drop(finish);
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: Pi-native API-key setup preserves provider-owned multi-field prompts
#[test]
fn pi_native_api_key_setup_preserves_provider_owned_multi_field_prompts() {
    let owner = FakeOwner::new(1);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let answers = Arc::clone(&seen);
    let backend = Arc::new(fake(move |interaction| {
        let token = AuthPrompt::new(AuthPromptKind::Secret, "Cloudflare API token")
            .with_placeholder("Token with AI Gateway access");
        let account =
            AuthPrompt::new(AuthPromptKind::Text, "Cloudflare account ID").with_placeholder("32-character account ID");
        for prompt in [token, account] {
            let value = interaction.prompt(prompt)?;
            answers.lock().unwrap().push(value);
        }
        Ok(json!({ "type": "api_key" }))
    }));
    let mut dependencies = dependencies(&backend);
    dependencies.backend_for = Arc::new(move |provider_id, auth_type| {
        assert_eq!((provider_id, auth_type), ("cloudflare", AuthType::ApiKey));
        Ok(Arc::clone(&backend) as Arc<dyn AuthBackend>)
    });
    let coordinator = AuthFlowCoordinator::new(dependencies);
    let start = AuthStartRequest {
        flow_id: FLOW_A.to_owned(),
        provider_id: "cloudflare".to_owned(),
        auth_type: AuthType::ApiKey,
    };
    coordinator.start(owner.clone(), &start).unwrap();
    let token = owner.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    assert_eq!(text(&token, "message"), "Cloudflare API token");
    assert_eq!(text(&token, "placeholder"), "Token with AI Gateway access");
    coordinator.respond(owner.as_ref(), &answer(&token, "token")).unwrap();
    let account = owner.wait(AUTH_PROMPT_CHANNEL, 2).remove(1);
    assert_eq!(text(&account, "message"), "Cloudflare account ID");
    coordinator.respond(owner.as_ref(), &answer(&account, "account")).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(*seen.lock().unwrap(), ["token", "account"]);
}

/// ts: device-code flow forwards the temporary code and opens its HTTPS verification page
#[test]
fn device_code_flow_forwards_the_temporary_code_and_opens_its_https_verification_page() {
    let owner = FakeOwner::new(1);
    let made = logging_in(|interaction| {
        interaction.notify(AuthEvent::DeviceCode {
            user_code: "ABCD-EFGH".to_owned(),
            verification_uri: "https://auth.openai.com/codex/device".to_owned(),
            interval_seconds: Some(5.0),
            expires_in_seconds: Some(900.0),
        })?;
        Ok(json!({}))
    });
    made.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(
        owner.messages(AUTH_EVENT_CHANNEL),
        [json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "type": "device_code", "userCode": "ABCD-EFGH",
            "verificationUri": "https://auth.openai.com/codex/device", "intervalSeconds": 5, "expiresInSeconds": 900
        })]
    );
    assert_eq!(*made.opened.lock().unwrap(), ["https://auth.openai.com/codex/device"]);
}

fn assert_page_is_blocked(url: &'static str) {
    let owner = FakeOwner::new(1);
    let made = logging_in(move |interaction| interaction.notify(auth_url(url)).map(|()| json!({})));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let errors = owner.wait(AUTH_ERROR_CHANNEL, 1);
    assert!(made.opened.lock().unwrap().is_empty());
    assert!(owner.messages(AUTH_EVENT_CHANNEL).is_empty());
    assert_eq!(text(&errors[0], "code"), "sign_in_failed");
}

/// ts: non-HTTPS authorization URLs are blocked before opening or crossing IPC
#[test]
fn non_https_authorization_urls_are_blocked_before_opening_or_crossing_ipc() {
    assert_page_is_blocked("http://evil.example/steal");
}

/// ts: Codex authorization rejects an unexpected HTTPS host before opening or crossing IPC
#[test]
fn codex_authorization_rejects_an_unexpected_https_host_before_opening_or_crossing_ipc() {
    assert_page_is_blocked("https://login.example/looks-safe");
}

/// ts: a different renderer cannot answer or cancel an owned flow
#[test]
fn a_different_renderer_cannot_answer_or_cancel_an_owned_flow() {
    let (owner, attacker) = (FakeOwner::new(1), FakeOwner::new(2));
    let made = logging_in(asking(AuthPromptKind::Text, "Continue"));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let prompt = owner.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    assert!(made.coordinator.respond(attacker.as_ref(), &answer(&prompt, "x")).is_err());
    assert!(made.coordinator.cancel(attacker.as_ref(), &request()).is_err());
    assert!(attacker.sent.lock().unwrap().is_empty());
    made.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: a replacement document in the same WebContents cannot control the old flow
#[test]
fn a_replacement_document_in_the_same_web_contents_cannot_control_the_old_flow() {
    let original = FakeOwner::document(1, "document-old");
    let replacement = FakeOwner::document(1, "document-new");
    let made = logging_in(asking(AuthPromptKind::Text, "Continue"));
    made.coordinator.start(original.clone(), &request()).unwrap();
    let prompt = original.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    let refused = made.coordinator.respond(replacement.as_ref(), &answer(&prompt, "x")).unwrap_err();
    assert!(refused.0.contains("not owned by this window"));
    let refused = made.coordinator.cancel(replacement.as_ref(), &request()).unwrap_err();
    assert!(refused.0.contains("not owned by this window"));
    assert!(replacement.sent.lock().unwrap().is_empty());
    original.invalidate();
}

/// ts: select prompts accept only an advertised option ID
#[test]
fn select_prompts_accept_only_an_advertised_option_id() {
    let owner = FakeOwner::new(1);
    let made = logging_in(asking(AuthPromptKind::Select(vec![option("browser", "Browser")]), "Choose"));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let prompt = owner.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    let refused = made.coordinator.respond(owner.as_ref(), &answer(&prompt, "bogus")).unwrap_err();
    assert!(refused.0.contains("available sign-in options"));
    made.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: explicit cancellation produces a cancelled terminal event, not an error
#[test]
fn explicit_cancellation_produces_a_cancelled_terminal_event_not_an_error() {
    let owner = FakeOwner::new(1);
    let made = logging_in(asking(AuthPromptKind::Secret, "Wait"));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_PROMPT_CHANNEL, 1);
    assert_eq!(made.coordinator.cancel(owner.as_ref(), &request()), Ok(CancelOutcome::Cancelled));
    assert_eq!(owner.wait(AUTH_DONE_CHANNEL, 1), [done(true)]);
    assert!(owner.messages(AUTH_ERROR_CHANNEL).is_empty());
}

/// ts: destroying the owner cancels silently and releases the global flow slot
#[test]
fn destroying_the_owner_cancels_silently_and_releases_the_global_flow_slot() {
    let (first, second) = (FakeOwner::new(1), FakeOwner::new(2));
    let made = logging_in(asking(AuthPromptKind::Text, "Wait"));
    made.coordinator.start(first.clone(), &request()).unwrap();
    first.wait(AUTH_PROMPT_CHANNEL, 1);
    first.destroy();
    start_when_free(&made.coordinator, &second, &request_for(FLOW_B));
    assert!(first.messages(AUTH_DONE_CHANNEL).is_empty());
    made.coordinator.cancel(second.as_ref(), &request_for(FLOW_B)).unwrap();
    second.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: renderer document/process invalidation cancels a flow even when WebContents survives
#[test]
fn renderer_document_process_invalidation_cancels_a_flow_even_when_web_contents_survives() {
    let owner = FakeOwner::new(1);
    let made = logging_in(asking(AuthPromptKind::Text, "Wait"));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_PROMPT_CHANNEL, 1);
    owner.invalidate();
    start_when_free(&made.coordinator, &owner, &request_for(FLOW_B));
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
    made.coordinator.cancel(owner.as_ref(), &request_for(FLOW_B)).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: the overall timeout aborts the flow and reports a safe retryable error
#[test]
fn the_overall_timeout_aborts_the_flow_and_reports_a_safe_retryable_error() {
    let owner = FakeOwner::new(1);
    let made = make(fake(asking(AuthPromptKind::Text, "Wait")), |dependencies| {
        dependencies.flow_timeout = Duration::from_millis(10);
    });
    made.coordinator.start(owner.clone(), &request()).unwrap();
    assert_eq!(
        owner.wait(AUTH_ERROR_CHANNEL, 1),
        [json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "code": "timed_out",
            "message": "ChatGPT sign-in timed out. Start a new sign-in attempt to try again."
        })]
    );
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
}

/// ts: timeout is terminal but cleanup gets a bounded chance before the slot is released
#[test]
fn timeout_is_terminal_but_cleanup_gets_a_bounded_chance_before_the_slot_is_released() {
    let calls = AtomicUsize::new(0);
    let (_never, forever) = gate();
    let backend = fake(move |_| {
        if calls.fetch_add(1, SeqCst) == 0 {
            pass(&forever);
        }
        Ok(json!({}))
    });
    let made = make(backend, |dependencies| {
        dependencies.flow_timeout = Duration::from_millis(50);
        dependencies.auth_cleanup_timeout = Duration::from_millis(300);
    });
    let (first, second) = (FakeOwner::new(1), FakeOwner::new(2));
    made.coordinator.start(first.clone(), &request()).unwrap();
    pause(Duration::from_millis(100));
    let refused = made.coordinator.start(second.clone(), &request_for(FLOW_B)).unwrap_err();
    assert!(refused.0.contains("Another ChatGPT sign-in is already in progress"));
    assert!(first.messages(AUTH_ERROR_CHANNEL).is_empty());
    first.wait(AUTH_ERROR_CHANNEL, 1);
    start_when_free(&made.coordinator, &second, &request_for(FLOW_B));
    second.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(made.backend.commits(), 1);
    assert!(made.backend.configured.load(SeqCst));
}

/// ts: cancelled authentication cannot commit a late credential
#[test]
fn cancelled_authentication_cannot_commit_a_late_credential() {
    let calls = AtomicUsize::new(0);
    let (started, login_started) = gate();
    let (finish, late) = gate();
    let made = logging_in(move |_| {
        if calls.fetch_add(1, SeqCst) == 0 {
            started.send(()).unwrap();
            pass(&late);
        }
        Ok(json!({ "late": true }))
    });
    let (first, second) = (FakeOwner::new(1), FakeOwner::new(2));
    made.coordinator.start(first.clone(), &request()).unwrap();
    pass(&login_started);
    assert_eq!(made.coordinator.cancel(first.as_ref(), &request()), Ok(CancelOutcome::Cancelled));
    assert!(first.messages(AUTH_DONE_CHANNEL).is_empty());
    assert_eq!(made.backend.commits(), 0);
    let refused = made.coordinator.start(second.clone(), &request_for(FLOW_B)).unwrap_err();
    assert!(refused.0.contains("Another ChatGPT sign-in is already in progress"));

    drop(finish);
    first.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(made.backend.commits(), 0);
    start_when_free(&made.coordinator, &second, &request_for(FLOW_B));
    second.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(made.backend.commits(), 1);
}

/// ts: late provider callbacks unwind through cleanup before the session is released
#[test]
fn late_provider_callbacks_unwind_through_cleanup_before_the_session_is_released() {
    let cleanups = Arc::new(AtomicUsize::new(0));
    let cleaned = Arc::clone(&cleanups);
    let (started, login_started) = gate();
    let (go_on, waiting) = gate();
    let made = logging_in(move |interaction| {
        started.send(()).unwrap();
        pass(&waiting);
        // A browser login starts its callback server before this, and its cleanup runs after it.
        interaction.notify(auth_url("https://auth.openai.com/oauth/authorize?state=late"))?;
        let pasted = interaction.prompt(AuthPrompt::new(AuthPromptKind::ManualCode, "Paste redirect URL"));
        cleaned.fetch_add(1, SeqCst);
        pasted.map(|_| json!({}))
    });
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    pass(&login_started);
    made.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
    let refused = made.coordinator.start(FakeOwner::new(2), &request_for(FLOW_B)).unwrap_err();
    assert!(refused.0.contains("Another ChatGPT sign-in is already in progress"));

    drop(go_on);
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(cleanups.load(SeqCst), 1);
    assert!(made.opened.lock().unwrap().is_empty());
    assert!(owner.messages(AUTH_EVENT_CHANNEL).is_empty());
}

/// ts: credential commit is a point of no return and cannot emit a false cancellation
#[test]
fn credential_commit_is_a_point_of_no_return_and_cannot_emit_a_false_cancellation() {
    let (started, commit_started) = gate();
    let (finish, finished) = gate();
    let started = Mutex::new(started);
    let mut backend = fake(|_| Ok(json!({ "token": "main-process-only" })));
    backend.commit = Box::new(move || {
        started.lock().unwrap().send(()).unwrap();
        pass(&finished);
        Ok(None)
    });
    let made = make(backend, |dependencies| dependencies.flow_timeout = Duration::from_millis(200));
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    pass(&commit_started);
    pause(Duration::from_millis(250));
    assert_eq!(made.coordinator.cancel(owner.as_ref(), &request()), Ok(CancelOutcome::Finishing));
    drop(finish);
    assert_eq!(owner.wait(AUTH_DONE_CHANNEL, 1), [done(false)]);
    assert!(owner.messages(AUTH_ERROR_CHANNEL).is_empty());
    assert_eq!(made.coordinator.status(PROVIDER_ID).unwrap().get("configured"), Some(&Value::Bool(true)));
}

/// ts: per-prompt abort clears the prompt without cancelling a successful flow
#[test]
fn per_prompt_abort_clears_the_prompt_without_cancelling_a_successful_flow() {
    let owner = FakeOwner::new(1);
    let made = logging_in(|interaction| {
        let signal = CancelToken::new();
        let withdraw = signal.clone();
        std::thread::spawn(move || {
            pause(Duration::from_millis(20));
            withdraw.abort();
        });
        let mut prompt = AuthPrompt::new(AuthPromptKind::ManualCode, "Paste a callback URL");
        prompt.signal = Some(signal);
        assert_eq!(interaction.prompt(prompt).unwrap_err().name, "AbortError");
        Ok(json!({}))
    });
    made.coordinator.start(owner.clone(), &request()).unwrap();
    assert_eq!(owner.wait(AUTH_DONE_CHANNEL, 1), [done(false)]);
}

/// ts: only one Codex login flow may run at once
#[test]
fn only_one_codex_login_flow_may_run_at_once() {
    let owner = FakeOwner::new(1);
    let made = logging_in(asking(AuthPromptKind::Text, "Wait"));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let refused = made.coordinator.start(FakeOwner::new(2), &request_for(FLOW_B)).unwrap_err();
    assert!(refused.0.contains("Another ChatGPT sign-in is already in progress"));
    made.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

/// ts: status and logout expose only the provider snapshot
#[test]
fn status_and_logout_expose_only_the_provider_snapshot() {
    let made = logging_in(|_| Ok(json!({})));
    let configured = |snapshot: Value| snapshot.get("configured").and_then(Value::as_bool);
    assert_eq!(configured(made.coordinator.status(PROVIDER_ID).unwrap()), Some(false));
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(configured(made.coordinator.status(PROVIDER_ID).unwrap()), Some(true));
    let mut signed_out = None;
    until("the finished flow", || {
        signed_out = made.coordinator.logout(PROVIDER_ID).ok();
        signed_out.is_some()
    });
    assert_eq!(configured(signed_out.unwrap()), Some(false));
}

/// A coordinator whose sign-in is unavailable and whose sign-out is `logout`.
fn signing_out(
    logout: impl Fn() -> Result<Arc<dyn LogoutBackend>, AuthFailure> + Send + Sync + 'static,
) -> (Made, Arc<AtomicUsize>) {
    let auth_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&auth_calls);
    let made = make(fake(|_| Ok(json!({}))), move |dependencies| {
        dependencies.backend_for = Arc::new(move |_, _| {
            calls.fetch_add(1, SeqCst);
            Err(AuthFailure::new("This API-key provider has no OAuth login."))
        });
        dependencies.logout_backend_for = Some(Arc::new(move |_| logout()));
    });
    (made, auth_calls)
}

fn logout_diagnostic(provider_id: &str) -> AuthDiagnostic {
    AuthDiagnostic {
        operation: "logout",
        provider_id: provider_id.to_owned(),
        error_name: "Error".to_owned(),
        error_code: None,
    }
}

/// ts: logout uses the credential-removal backend without requiring an OAuth setup backend
#[test]
fn logout_uses_the_credential_removal_backend_without_requiring_an_oauth_setup_backend() {
    let status = json!({ "id": "anthropic", "hasKey": true, "canLogout": false });
    let mut backend = fake(|_| Ok(json!({})));
    let answer = status.clone();
    backend.snapshot = Box::new(move |_| Ok(answer.clone()));
    backend.configured.store(true, SeqCst);
    let backend = Arc::new(backend);
    let removal = Arc::clone(&backend);
    let (made, auth_calls) = signing_out(move || Ok(Arc::clone(&removal) as Arc<dyn LogoutBackend>));
    assert_eq!(made.coordinator.logout("anthropic"), Ok(status));
    assert!(!backend.configured.load(SeqCst), "the credential was not deleted");
    assert_eq!(auth_calls.load(SeqCst), 0);
}

/// ts: a post-delete snapshot failure reports committed logout with unknown ambient auth
#[test]
fn a_post_delete_snapshot_failure_reports_committed_logout_with_unknown_ambient_auth() {
    let fallback = json!({ "id": "anthropic", "hasKey": null, "canLogout": false });
    let mut backend = fake(|_| Ok(json!({})));
    backend.snapshot = Box::new(|_| Err(AuthFailure::new("status read failed after delete")));
    backend.fallback = Some(fallback.clone());
    backend.configured.store(true, SeqCst);
    let backend = Arc::new(backend);
    let removal = Arc::clone(&backend);
    let (made, _) = signing_out(move || Ok(Arc::clone(&removal) as Arc<dyn LogoutBackend>));
    assert_eq!(made.coordinator.logout("anthropic"), Ok(fallback));
    assert!(!backend.configured.load(SeqCst), "the credential was not deleted");
}

/// ts: pre-commit logout failures never expose credential-store paths
#[test]
fn pre_commit_logout_failures_never_expose_credential_store_paths() {
    let (made, _) = signing_out(|| {
        let mut backend = fake(|_| Ok(json!({})));
        backend.logout = Box::new(|| {
            Err(AuthFailure::new(
                "EACCES opening /Users/private-name/Library/Application Support/Aiden/pi-credentials.json",
            ))
        });
        Ok(Arc::new(backend))
    });
    let refused = made.coordinator.logout("anthropic").unwrap_err();
    assert_eq!(refused.0, "Provider sign-out did not complete. Try again.");
    assert_eq!(*made.diagnostics.lock().unwrap(), [logout_diagnostic("anthropic")]);
}

/// ts: logout backend resolution failures are normalized before crossing IPC
#[test]
fn logout_backend_resolution_failures_are_normalized_before_crossing_ipc() {
    let (made, _) =
        signing_out(|| Err(AuthFailure::new("Provider catalog failed at /Users/private-name/catalog.json")));
    let refused = made.coordinator.logout("removed-provider").unwrap_err();
    assert_eq!(refused.0, "Provider sign-out did not complete. Try again.");
    assert_eq!(*made.diagnostics.lock().unwrap(), [logout_diagnostic("removed-provider")]);
}

const SENTINEL: &str = "eyJhbGciOiJub25lIn0.super-secret-token.signature";

/// ts: raw provider errors and token-like text never cross IPC or diagnostics
#[test]
fn raw_provider_errors_and_token_like_text_never_cross_ipc_or_diagnostics() {
    let owner = FakeOwner::new(1);
    let made = logging_in(|_| Err(AuthFailure::new(format!("token exchange rejected access_token={SENTINEL}"))));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_ERROR_CHANNEL, 1);
    assert!(!owner.everything().contains(SENTINEL));
    let login = AuthDiagnostic { operation: "login", ..logout_diagnostic(PROVIDER_ID) };
    assert_eq!(*made.diagnostics.lock().unwrap(), [login]);
}

/// ts: provider display text and option IDs are replaced with structured app-owned copy
#[test]
fn provider_display_text_and_option_ids_are_replaced_with_structured_app_owned_copy() {
    let owner = FakeOwner::new(1);
    let made = logging_in(|interaction| {
        interaction.notify(AuthEvent::Info {
            message: format!("Bearer {SENTINEL}"),
            links: vec![AuthLink {
                url: format!("https://auth.openai.com/help?client_secret={SENTINEL}"),
                label: Some(format!("api_key={SENTINEL}")),
            }],
        })?;
        let secret = AuthOption {
            id: format!("client_secret={SENTINEL}"),
            label: "sk-provider-secret-value".to_owned(),
            description: Some(format!("Bearer abc+/def== {SENTINEL}")),
        };
        let kind = AuthPromptKind::Select(vec![secret]);
        interaction.prompt(AuthPrompt::new(kind, &format!("token={SENTINEL}"))).map(|_| json!({}))
    });
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let prompts = owner.wait(AUTH_PROMPT_CHANNEL, 1);
    assert!(!owner.everything().contains(SENTINEL));
    assert!(!owner.everything().contains("sk-provider-secret-value"));
    assert_eq!(
        owner.messages(AUTH_EVENT_CHANNEL),
        [json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "type": "info",
            "message": "OpenAI provided an update during sign-in."
        })]
    );
    assert_eq!(prompts[0].get("options"), Some(&json!([{ "id": "option-1", "label": "Sign-in option 1" }])));
    made.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
}

fn failing_with(failure: AuthFailure) -> (Arc<FakeOwner>, Value) {
    let owner = FakeOwner::new(1);
    let made = logging_in(move |_| Err(failure.clone()));
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let error = owner.wait(AUTH_ERROR_CHANNEL, 1).remove(0);
    (owner, error)
}

/// ts: known provider failures map to actionable, sanitized error codes
#[test]
fn known_provider_failures_map_to_actionable_sanitized_error_codes() {
    let busy = AuthFailure::new("listen EADDRINUSE: address already in use 127.0.0.1:1455").with_code("EADDRINUSE");
    for (failure, code) in [
        (busy, "port_busy"),
        (AuthFailure::new("HTTP 429: rate limit exceeded"), "rate_limited"),
        (AuthFailure::new("State mismatch: sentinel-secret"), "verification_failed"),
    ] {
        let (owner, error) = failing_with(failure);
        assert_eq!(text(&error, "code"), code);
        assert!(!owner.everything().contains("sentinel-secret"));
    }
}

/// ts: Pi device-code expiry is classified as a timeout with retry guidance
#[test]
fn pi_device_code_expiry_is_classified_as_a_timeout_with_retry_guidance() {
    let (_, error) = failing_with(AuthFailure::new("Device flow timed out"));
    assert_eq!(
        error,
        json!({
            "flowId": FLOW_A, "providerId": PROVIDER_ID, "code": "timed_out",
            "message": "ChatGPT sign-in expired. Start a new sign-in attempt to try again."
        })
    );
}

/// A provider whose sign-out says it started and then waits for the gate.
fn slow_logout() -> (Made, Mutex<Receiver<()>>, Sender<()>) {
    let (started, logout_started) = gate();
    let (finish, finished) = gate();
    let started = Mutex::new(started);
    let mut backend = fake(|_| Ok(json!({})));
    backend.logout = Box::new(move || {
        started.lock().unwrap().send(()).unwrap();
        pass(&finished);
        Ok(())
    });
    (make(backend, |_| {}), logout_started, finish)
}

/// ts: login cannot start while logout is mutating credentials
#[test]
fn login_cannot_start_while_logout_is_mutating_credentials() {
    let (made, logout_started, finish) = slow_logout();
    let coordinator = made.coordinator.clone();
    let logout = std::thread::spawn(move || coordinator.logout(PROVIDER_ID));
    pass(&logout_started);
    let refused = made.coordinator.start(FakeOwner::new(1), &request()).unwrap_err();
    assert!(refused.0.contains("sign-out is still in progress"));
    drop(finish);
    logout.join().unwrap().unwrap();
}

/// Shuts down on another thread; the flag is set once it has returned.
fn shut_down(coordinator: &AuthFlowCoordinator) -> (std::thread::JoinHandle<()>, Arc<AtomicBool>) {
    let resolved = Arc::new(AtomicBool::new(false));
    let (coordinator, flag) = (coordinator.clone(), Arc::clone(&resolved));
    let shutdown = std::thread::spawn(move || {
        coordinator.shutdown();
        flag.store(true, SeqCst);
    });
    pause(SETTLE);
    (shutdown, resolved)
}

/// ts: shutdown waits for an in-flight credential commit before resolving
#[test]
fn shutdown_waits_for_an_in_flight_credential_commit_before_resolving() {
    let (started, commit_started) = gate();
    let (finish, finished) = gate();
    let started = Mutex::new(started);
    let mut backend = fake(|_| Ok(json!({ "token": "main-process-only" })));
    backend.commit = Box::new(move || {
        started.lock().unwrap().send(()).unwrap();
        pass(&finished);
        Ok(None)
    });
    let made = make(backend, |_| {});
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    pass(&commit_started);
    let (shutdown, resolved) = shut_down(&made.coordinator);
    assert!(!resolved.load(SeqCst));
    let refused = made.coordinator.start(owner.clone(), &request_for(FLOW_B)).unwrap_err();
    assert!(refused.0.contains("shutting down"));
    drop(finish);
    shutdown.join().unwrap();
    assert!(made.backend.configured.load(SeqCst));
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
}

/// Main's quit waits for the provider's model list here, up to its own limit; the credential is
/// stored already, so nothing is lost by leaving at once.
#[test]
fn shutdown_ends_what_follows_a_stored_credential_without_waiting_for_it() {
    let (started, list_asked) = gate();
    let (finish, finished) = gate();
    let started = Mutex::new(started);
    let signal = Arc::new(Mutex::new(None::<CancelToken>));
    let given = Arc::clone(&signal);
    let mut backend = fake(|_| Ok(json!({ "token": "main-process-only" })));
    backend.after_commit = Box::new(move |signal| {
        *given.lock().unwrap() = Some(signal.clone());
        started.lock().unwrap().send(()).unwrap();
        pass(&finished);
        None
    });
    let made = make(backend, |_| {});
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    pass(&list_asked);
    let ended = || signal.lock().unwrap().as_ref().unwrap().is_aborted();
    assert!(made.backend.configured.load(SeqCst) && !ended());
    // Returns although the list is still held.
    made.coordinator.shutdown();
    assert!(ended());
    drop(finish);
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
}

/// The provider's model list may fail after the sign-in: that is its warning, not its failure.
#[test]
fn what_follows_a_stored_credential_can_only_warn() {
    let mut backend = fake(|_| Ok(json!({ "token": "main-process-only" })));
    backend.after_commit = Box::new(|_| Some("The models could not be read.".to_owned()));
    let made = make(backend, |_| {});
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    let done = owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(text(&done[0], "warning"), "The models could not be read.");
}

/// ts: shutdown waits for an aborted authentication backend to finish cleanup
#[test]
fn shutdown_waits_for_an_aborted_authentication_backend_to_finish_cleanup() {
    let (started, login_started) = gate();
    let (finish, finished) = gate();
    let started = Mutex::new(started);
    let made = logging_in(move |_| {
        started.lock().unwrap().send(()).unwrap();
        pass(&finished);
        Ok(json!({ "late": true }))
    });
    let owner = FakeOwner::new(1);
    made.coordinator.start(owner.clone(), &request()).unwrap();
    pass(&login_started);
    let (shutdown, resolved) = shut_down(&made.coordinator);
    assert!(!resolved.load(SeqCst));
    drop(finish);
    shutdown.join().unwrap();
    assert_eq!(made.backend.commits(), 0);
    assert!(owner.messages(AUTH_DONE_CHANNEL).is_empty());
}

/// ts: shutdown waits for an in-flight logout before resolving
#[test]
fn shutdown_waits_for_an_in_flight_logout_before_resolving() {
    let (made, logout_started, finish) = slow_logout();
    let coordinator = made.coordinator.clone();
    let logout = std::thread::spawn(move || coordinator.logout(PROVIDER_ID));
    pass(&logout_started);
    let (shutdown, resolved) = shut_down(&made.coordinator);
    assert!(!resolved.load(SeqCst));
    drop(finish);
    logout.join().unwrap().unwrap();
    shutdown.join().unwrap();
    assert!(resolved.load(SeqCst));
}

/// ts: IPC request parsers reject malformed IDs, excess fields, and oversized input
#[test]
fn ipc_request_parsers_reject_malformed_ids_excess_fields_and_oversized_input() {
    let refused = parse_auth_start_request(&json!({ "flowId": "guessable", "providerId": PROVIDER_ID })).unwrap_err();
    assert!(refused.0.contains("flow ID is invalid"));
    let extra = json!({ "flowId": FLOW_A, "providerId": PROVIDER_ID, "extra": true });
    assert!(parse_auth_start_request(&extra).unwrap_err().0.contains("invalid shape"));
    let long = "x".repeat(8_193);
    let oversized = json!({ "flowId": FLOW_A, "providerId": PROVIDER_ID, "promptId": PROMPT_A, "value": long });
    assert!(parse_auth_response_request(&oversized).unwrap_err().0.contains("response is invalid"));
}

/// ts: a committed sign-in counts once by how it signed in, and a cancelled one counts nothing
#[test]
fn a_committed_sign_in_counts_once_by_how_it_signed_in_and_a_cancelled_one_counts_nothing() {
    let counted = Arc::new(Mutex::new(Vec::new()));
    let counting = |login: Box<Login>| {
        let counted = Arc::clone(&counted);
        make(fake(login), move |dependencies| {
            dependencies.connected = Arc::new(move |provider_id, auth_type| {
                counted.lock().unwrap().push((provider_id.to_owned(), auth_type));
            });
        })
    };
    let owner = FakeOwner::new(1);
    let authenticated = counting(Box::new(|_| Ok(json!({}))));
    authenticated.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(*counted.lock().unwrap(), [(PROVIDER_ID.to_owned(), AuthType::OAuth)]);

    counted.lock().unwrap().clear();
    let owner = FakeOwner::new(2);
    let keyed = counting(Box::new(asking(AuthPromptKind::Secret, "API token")));
    let start =
        AuthStartRequest { provider_id: "cloudflare-workers-ai".to_owned(), auth_type: AuthType::ApiKey, ..request() };
    keyed.coordinator.start(owner.clone(), &start).unwrap();
    let prompt = owner.wait(AUTH_PROMPT_CHANNEL, 1).remove(0);
    keyed.coordinator.respond(owner.as_ref(), &answer(&prompt, "token")).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert_eq!(*counted.lock().unwrap(), [("cloudflare-workers-ai".to_owned(), AuthType::ApiKey)]);

    counted.lock().unwrap().clear();
    let owner = FakeOwner::new(3);
    let cancelled = counting(Box::new(asking(AuthPromptKind::ManualCode, "Paste a callback URL")));
    cancelled.coordinator.start(owner.clone(), &request()).unwrap();
    owner.wait(AUTH_PROMPT_CHANNEL, 1);
    cancelled.coordinator.cancel(owner.as_ref(), &request()).unwrap();
    owner.wait(AUTH_DONE_CHANNEL, 1);
    assert!(counted.lock().unwrap().is_empty());
}
