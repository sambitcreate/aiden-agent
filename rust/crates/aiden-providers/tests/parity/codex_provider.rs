//! port-of: main/services/codex-provider.test.ts
//!
//! The provider transport is the test's, as in TypeScript; where TypeScript let Pi's own Codex
//! transport run against a stubbed `fetch`, [`pi_order_stream`] calls the hooks and checks the
//! signal in Pi's order.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_json::{Value, json};
use aiden_pi_ai::types::StopReason;
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Context, EventStream, Model};
use aiden_providers::codex_provider::*;
use aiden_providers::codex_transport::CodexTransport;
use aiden_providers::pi_catalog_refresh::{CredentialStore, InMemoryCredentialStore};
use aiden_providers::pi_remote_catalog::{CancelToken, Credential, OAuthAuth, PiError, oauth_credential};

/// Waits out `time` on the real clock.
fn pause(time: Duration) {
    let clock = SystemClock::new();
    while let Some(left) = time.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        std::thread::park_timeout(left);
    }
}

const CODEX: &str = "openai-codex";
const SOL: &str = "gpt-5.6-sol";
/// Short enough for a test, long enough that a busy machine doesn't reach it by accident.
const AUTH_TIMEOUT: Duration = Duration::from_millis(300);
const OPERATION_TIMEOUT: Duration = Duration::from_millis(700);

/// `deferred()`.
struct Deferred<T>(Arc<(Mutex<Option<T>>, Condvar)>);

impl<T> Clone for Deferred<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Clone> Deferred<T> {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(None), Condvar::new())))
    }
    fn set(&self, value: T) {
        self.0.0.lock().unwrap().get_or_insert(value);
        self.0.1.notify_all();
    }
    fn wait(&self) -> T {
        let (guard, timeout) =
            self.0.1.wait_timeout_while(self.0.0.lock().unwrap(), Duration::from_secs(20), |v| v.is_none()).unwrap();
        assert!(!timeout.timed_out(), "nothing settled the deferred value");
        guard.clone().unwrap()
    }
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let (clock, deadline) = (SystemClock::new(), Duration::from_secs(20));
    while !check() {
        assert!(clock.monotonic() < deadline, "{what}");
        pause(Duration::from_millis(2));
    }
}

fn now() -> i64 {
    SystemClock::new().now_ms()
}

fn credential(access: &str, expires: i64) -> Credential {
    oauth_credential(access, &format!("{access}-refresh"), expires)
}

fn fresh(access: &str) -> Credential {
    credential(access, now() + 5 * 60_000)
}

fn expired() -> Credential {
    credential("expired-access", 0)
}

fn error(message: &str) -> PiError {
    PiError::named("Error", message)
}

fn store(initial: Option<Credential>) -> Arc<InMemoryCredentialStore> {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    if let Some(initial) = initial {
        credentials.modify(CODEX, &|_| Ok(initial.clone())).unwrap();
    }
    credentials
}

fn message(model: &Model, stop_reason: StopReason, error_message: Option<&str>) -> AssistantMessage {
    let mut message = AssistantMessage::pending(model, now() as f64);
    message.stop_reason = stop_reason;
    message.error_message = error_message.map(str::to_owned);
    message
}

/// `terminalStream`.
fn terminal(
    model: &Model,
    options: &CodexStreamOptions,
    stop_reason: StopReason,
    error_message: Option<&str>,
) -> EventStream {
    let (events, receiver) = mpsc::channel();
    let message = message(model, stop_reason, error_message);
    if matches!(stop_reason, StopReason::Error | StopReason::Aborted) {
        events.send(AssistantMessageEvent::Error { reason: stop_reason, error: message }).unwrap();
    } else {
        events.send(AssistantMessageEvent::Start).unwrap();
        events.send(AssistantMessageEvent::Done { reason: stop_reason, message }).unwrap();
    }
    EventStream::new(receiver, options.request.abort.clone().unwrap_or_default())
}

/// `completedStream`: reports the response status first.
fn completed(model: &Model, options: &CodexStreamOptions, status: u16) -> EventStream {
    options.on_response.as_ref().expect("the service observes responses")(status, model);
    if status == 200 {
        terminal(model, options, StopReason::Stop, None)
    } else {
        terminal(model, options, StopReason::Error, Some("Unauthorized"))
    }
}

/// Pi's Codex transport as the service sees it: the payload hook, the signal, the request, the
/// response hook, the signal. `sent` counts requests.
fn pi_order_stream(sent: Arc<AtomicUsize>) -> Arc<CodexStream> {
    Arc::new(move |model, _context, options| {
        let aborted = || options.request.abort.as_ref().is_some_and(|abort| abort.is_aborted());
        let stopped = || Ok(terminal(model, options, StopReason::Aborted, Some("Request was aborted")));
        if let Some(hook) = &options.request.on_payload {
            hook(&json!({ "model": model.id.as_str() }), model);
        }
        if aborted() {
            return stopped();
        }
        sent.fetch_add(1, SeqCst);
        if let Some(hook) = &options.on_response {
            hook(200, model);
        }
        if aborted() { stopped() } else { Ok(terminal(model, options, StopReason::Stop, None)) }
    })
}

fn stopping() -> Arc<CodexStream> {
    Arc::new(|model, _, options| Ok(terminal(model, options, StopReason::Stop, None)))
}

fn oauth() -> OAuthAuth {
    OAuthAuth {
        name: "ChatGPT".to_owned(),
        login: Arc::new(|| Err(error("sign-in is not part of this test"))),
        refresh: Arc::new(|_| Err(error("refresh is not part of this test"))),
        to_auth: Arc::new(|credential| Ok(json!({ "apiKey": credential.get("access").cloned().unwrap() }))),
    }
}

fn refreshing(refresh: impl Fn() -> Result<Credential, PiError> + Send + Sync + 'static) -> OAuthAuth {
    OAuthAuth { refresh: Arc::new(move |_| refresh()), ..oauth() }
}

fn authorizing(to_auth: impl Fn(&Credential) -> Result<Value, PiError> + Send + Sync + 'static) -> OAuthAuth {
    OAuthAuth { to_auth: Arc::new(to_auth), ..oauth() }
}

fn service_with(
    credentials: Arc<dyn CredentialStore>,
    oauth: OAuthAuth,
    stream: Arc<CodexStream>,
    options: CodexProviderOptions,
) -> CodexProviderService {
    let models = PiCodexModels { credentials: Arc::clone(&credentials), oauth, stream };
    CodexProviderService::new(Arc::new(models), credentials, options).unwrap()
}

fn service(credentials: &Arc<InMemoryCredentialStore>, oauth: OAuthAuth) -> CodexProviderService {
    service_with(credentials.clone(), oauth, stopping(), CodexProviderOptions::default())
}

fn streaming(credentials: &Arc<InMemoryCredentialStore>, stream: Arc<CodexStream>) -> CodexProviderService {
    service_with(credentials.clone(), oauth(), stream, CodexProviderOptions::default())
}

fn impatient() -> CodexProviderOptions {
    CodexProviderOptions {
        auth_timeout: AUTH_TIMEOUT,
        refresh_operation_timeout: OPERATION_TIMEOUT,
        ..CodexProviderOptions::default()
    }
}

fn run(service: &CodexProviderService, options: &CodexStreamOptions) -> AssistantMessage {
    let model = service.model(SOL).unwrap();
    service.stream_simple(&model, &Context::default(), options).result().expect("a final message")
}

fn in_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> thread::JoinHandle<T> {
    thread::spawn(work)
}

fn preflight(service: &CodexProviderService) -> thread::JoinHandle<Result<Model, CodexRuntimeError>> {
    let service = service.clone();
    in_background(move || service.prepare_runtime_model(SOL, None))
}

fn needs_attention(service: &CodexProviderService) -> bool {
    service.snapshot().unwrap().needs_attention
}

fn code(result: Result<Model, CodexRuntimeError>) -> CodexRuntimeErrorCode {
    result.expect_err("the request must not start").code
}

/// ts: reports stored OAuth as configured without claiming live connectivity
#[test]
fn reports_stored_oauth_as_configured_without_claiming_live_connectivity() {
    let snapshot = service(&store(Some(expired())), oauth()).snapshot().unwrap();
    assert!(snapshot.configured);
    assert!(!snapshot.needs_attention);
    assert!(!snapshot.models.is_empty());
    let sol = snapshot.models.iter().find(|model| model.id == SOL).unwrap();
    assert_eq!(sol.thinking_levels, ["low", "medium", "high", "xhigh", "max"]);
}

/// A collection whose model list is the test's.
struct ListedModels {
    inner: PiCodexModels,
    models: Vec<Model>,
}

impl CodexModels for ListedModels {
    fn oauth(&self) -> Option<OAuthAuth> {
        self.inner.oauth()
    }
    fn stream(&self) -> Arc<CodexStream> {
        self.inner.stream()
    }
    fn models(&self) -> Vec<Model> {
        self.models.clone()
    }
    fn signed_in(&self) -> Result<bool, PiError> {
        self.inner.signed_in()
    }
    fn logout(&self) -> Result<(), PiError> {
        self.inner.logout()
    }
}

fn service_listing(models: Vec<Model>) -> CodexProviderService {
    let credentials = store(None);
    let inner = PiCodexModels { credentials: credentials.clone(), oauth: oauth(), stream: stopping() };
    CodexProviderService::new(Arc::new(ListedModels { inner, models }), credentials, CodexProviderOptions::default())
        .unwrap()
}

fn sol() -> Model {
    aiden_pi_ai::catalog::pinned_model(CODEX, SOL).unwrap()
}

/// ts: uses an injected Models collection instead of constructing a private registry
#[test]
fn uses_an_injected_models_collection_instead_of_constructing_a_private_registry() {
    let injected = Model { name: "Injected".to_owned(), ..sol() };
    let service = service_listing(vec![injected.clone()]);
    assert_eq!(service.model(SOL), Some(injected));
}

/// ts: validates Codex thinking choices against the exact selected model
#[test]
fn validates_codex_thinking_choices_against_the_exact_selected_model() {
    let mut without_max = Model { id: "codex-without-max".to_owned(), ..sol() };
    without_max.thinking_level_map = json!({ "xhigh": "xhigh", "minimal": "low" }).as_object().cloned();
    let service = service_listing(vec![sol(), without_max]);
    let parse = |model: &str, level: &str| service.parse_thinking_selection(&Value::from(model), &Value::from(level));
    assert_eq!(parse("codex-without-max", "xhigh"), Ok(("codex-without-max".to_owned(), "xhigh")));
    assert_eq!(parse(SOL, "max"), Ok((SOL.to_owned(), "max")));
    assert!(parse("codex-without-max", "max").unwrap_err().contains("not supported"));
    assert!(parse(SOL, "minimal").unwrap_err().contains("not supported"));
    assert!(parse("unknown", "high").unwrap_err().contains("does not support thinking"));
}

/// ts: stages OAuth credentials until the owning flow explicitly commits
#[test]
fn stages_oauth_credentials_until_the_owning_flow_explicitly_commits() {
    let credentials = store(None);
    let signed_in = oauth_credential("access-secret", "refresh-secret", now() + 60_000);
    let login = signed_in.clone();
    let service = service(&credentials, OAuthAuth { login: Arc::new(move || Ok(login.clone())), ..oauth() });
    let staged = service.authenticate().unwrap();
    assert_eq!(credentials.read(CODEX).unwrap(), None);
    service.commit_credential(&staged).unwrap();
    assert_eq!(credentials.read(CODEX).unwrap(), Some(signed_in));
}

/// ts: notifies every renderer after healthy login and logout configuration changes
#[test]
fn notifies_every_renderer_after_healthy_login_and_logout_configuration_changes() {
    let cleanups = Arc::new(AtomicUsize::new(0));
    let counted = cleanups.clone();
    let options = CodexProviderOptions {
        cleanup_sessions: Arc::new(move || {
            counted.fetch_add(1, SeqCst);
            Ok(())
        }),
        ..CodexProviderOptions::default()
    };
    let service = service_with(store(None), oauth(), stopping(), options);
    let changes = Arc::new(Mutex::new(Vec::new()));
    let seen = changes.clone();
    let unsubscribe = service.on_status_change(move |needs_attention| seen.lock().unwrap().push(needs_attention));
    service.commit_credential(&fresh("access-secret")).unwrap();
    service.logout().unwrap();
    assert_eq!(*changes.lock().unwrap(), [false, false]);
    assert_eq!(cleanups.load(SeqCst), 2);
    unsubscribe();
    service.logout().unwrap();
    assert_eq!(changes.lock().unwrap().len(), 2);
}

/// ts: preflights request auth, preserves failed credentials, and exposes only safe repair copy
#[test]
fn preflights_request_auth_preserves_failed_credentials_and_exposes_only_safe_repair_copy() {
    let stored = oauth_credential("access-secret-that-must-not-escape", "refresh-secret-that-must-not-escape", 0);
    let credentials = store(Some(stored.clone()));
    let fails = Arc::new(AtomicBool::new(true));
    let failing = fails.clone();
    let service = service(
        &credentials,
        refreshing(move || {
            if failing.load(SeqCst) {
                Err(error("invalid_grant: refresh-secret-that-must-not-escape"))
            } else {
                Ok(fresh("refreshed-access"))
            }
        }),
    );
    let failure = service.prepare_runtime_model(SOL, None).unwrap_err();
    assert_eq!(failure.code, CodexRuntimeErrorCode::SignInNeedsAttention);
    assert!(!failure.message.contains("secret"));
    assert_eq!(credentials.read(CODEX).unwrap(), Some(stored));
    assert!(needs_attention(&service));

    fails.store(false, SeqCst);
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert!(!needs_attention(&service));
}

/// ts: keeps transient refresh failures recoverable without hiding Codex
#[test]
fn keeps_transient_refresh_failures_recoverable_without_hiding_codex() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let service = service(
        &store(Some(expired())),
        refreshing(move || match counted.fetch_add(1, SeqCst) {
            0 => Err(error("OpenAI Codex token refresh error: offline")),
            _ => Ok(fresh("recovered-access")),
        }),
    );
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);
    assert!(!needs_attention(&service));
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert!(!needs_attention(&service));
    assert_eq!(calls.load(SeqCst), 2);
}

/// ts: refreshes within the expiry safety window before request setup
#[test]
fn refreshes_within_the_expiry_safety_window_before_request_setup() {
    let start = now();
    let credentials = store(Some(credential("almost-expired-access", start + 30_000)));
    let refreshed = credential("preemptively-refreshed", start + 5 * 60_000);
    let calls = Arc::new(AtomicUsize::new(0));
    let (counted, rotated) = (calls.clone(), refreshed.clone());
    let refresh = refreshing(move || {
        counted.fetch_add(1, SeqCst);
        Ok(rotated.clone())
    });
    let options = CodexProviderOptions { now_ms: Arc::new(move || start), ..CodexProviderOptions::default() };
    let service = service_with(credentials.clone(), refresh, stopping(), options);
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert_eq!(calls.load(SeqCst), 1);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(refreshed));
}

/// A refresh that waits for the test: `(oauth, started, result, calls)`.
#[allow(clippy::type_complexity, reason = "one test fixture")]
fn held_refresh() -> (OAuthAuth, Deferred<()>, Deferred<Result<Credential, PiError>>, Arc<AtomicUsize>) {
    let (started, result) = (Deferred::new(), Deferred::<Result<Credential, PiError>>::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let refresh = refreshing({
        let (started, result, calls) = (started.clone(), result.clone(), calls.clone());
        move || {
            calls.fetch_add(1, SeqCst);
            started.set(());
            result.wait()
        }
    });
    (refresh, started, result, calls)
}

/// ts: concurrent refresh waiters survive the shared generation abort
#[test]
fn concurrent_refresh_waiters_survive_the_shared_generation_abort() {
    let credentials = store(Some(expired()));
    let (refresh, started, result, calls) = held_refresh();
    let service = service(&credentials, refresh);
    let (first, second) = (preflight(&service), preflight(&service));
    started.wait();
    // Both requests had time to join the one refresh.
    pause(Duration::from_millis(50));
    assert_eq!(calls.load(SeqCst), 1);

    let rotated = fresh("rotated-access");
    result.set(Ok(rotated.clone()));
    assert_eq!(first.join().unwrap().unwrap().id, SOL);
    assert_eq!(second.join().unwrap().unwrap().id, SOL);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(rotated));
    assert_eq!(calls.load(SeqCst), 1);
}

/// A store with the test's `read` and `modify`.
struct ScriptedStore {
    read: Box<dyn Fn() -> Result<Option<Credential>, PiError> + Send + Sync>,
    modify: Box<dyn Fn() -> Result<Credential, PiError> + Send + Sync>,
}

impl CredentialStore for ScriptedStore {
    fn read(&self, _: &str) -> Result<Option<Credential>, PiError> {
        (self.read)()
    }
    fn modify(
        &self,
        _: &str,
        _: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        (self.modify)()
    }
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        Ok(Vec::new())
    }
    fn delete(&self, _: &str) -> Result<(), PiError> {
        Ok(())
    }
}

/// ts: an already-cancelled auth wait still observes a later credential-read rejection
#[test]
fn an_already_cancelled_auth_wait_still_observes_a_later_credential_read_rejection() {
    let pending = Deferred::<Result<Option<Credential>, PiError>>::new();
    let finished = Deferred::new();
    let credentials = Arc::new(ScriptedStore {
        read: Box::new({
            let (pending, finished) = (pending.clone(), finished.clone());
            move || {
                let outcome = pending.wait();
                finished.set(());
                outcome
            }
        }),
        modify: Box::new(|| Err(error("unused"))),
    });
    let service = service_with(credentials, oauth(), stopping(), CodexProviderOptions::default());
    let signal = CancelToken::new();
    signal.abort();
    assert_eq!(code(service.prepare_runtime_model(SOL, Some(&signal))), CodexRuntimeErrorCode::RequestCancelled);
    pending.set(Err(error("credential read failed after cancellation")));
    finished.wait();
}

/// ts: classifies Pi's bodyless refresh status errors as requiring sign-in
#[test]
fn classifies_pis_bodyless_refresh_status_errors_as_requiring_sign_in() {
    for status in [400, 403] {
        let service = service(
            &store(Some(expired())),
            refreshing(move || Err(error(&format!("OpenAI Codex token refresh failed ({status}): Forbidden")))),
        );
        assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::SignInNeedsAttention);
        assert!(needs_attention(&service));
    }
}

/// ts: a definitive refresh rejection updates health after its caller times out
#[test]
fn a_definitive_refresh_rejection_updates_health_after_its_caller_times_out() {
    let (refresh, _, result, _) = held_refresh();
    let options = CodexProviderOptions { auth_timeout: AUTH_TIMEOUT, ..CodexProviderOptions::default() };
    let service = service_with(store(Some(expired())), refresh, stopping(), options);
    let changed = Deferred::new();
    let seen = changed.clone();
    let _unsubscribe = service.on_status_change(move |needs_attention| {
        if needs_attention {
            seen.set(());
        }
    });
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);
    assert!(!needs_attention(&service));
    result.set(Err(error("invalid_grant")));
    changed.wait();
    assert!(needs_attention(&service));
}

/// The first refresh waits for the test; later ones answer with `then`.
#[allow(clippy::type_complexity, reason = "one test fixture")]
fn first_refresh_held(
    then: Result<Credential, PiError>,
) -> (OAuthAuth, Deferred<Result<Credential, PiError>>, Arc<AtomicUsize>) {
    let first = Deferred::<Result<Credential, PiError>>::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (held, counted) = (first.clone(), calls.clone());
    let refresh = refreshing(move || if counted.fetch_add(1, SeqCst) == 0 { held.wait() } else { then.clone() });
    (refresh, first, calls)
}

/// ts: a terminal operation deadline releases a hung refresh so a later retry can recover
#[test]
fn a_terminal_operation_deadline_releases_a_hung_refresh_so_a_later_retry_can_recover() {
    let credentials = store(Some(expired()));
    let recovered = fresh("recovered-access");
    let (refresh, first, calls) = first_refresh_held(Ok(recovered.clone()));
    let service = service_with(credentials.clone(), refresh, stopping(), impatient());
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);

    pause(OPERATION_TIMEOUT);
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert_eq!(calls.load(SeqCst), 2);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(recovered.clone()));

    first.set(Ok(fresh("late-stale-access")));
    pause(Duration::from_millis(50));
    assert_eq!(credentials.read(CODEX).unwrap(), Some(recovered));
}

/// Serializes writes; the first one stalls between its decision and its commit.
struct StalledWriteStore {
    current: Mutex<Credential>,
    writes: Mutex<usize>,
    entered: Deferred<()>,
    release: Deferred<()>,
    committed: Deferred<()>,
}

impl CredentialStore for StalledWriteStore {
    fn read(&self, _: &str) -> Result<Option<Credential>, PiError> {
        Ok(Some(self.current.lock().unwrap().clone()))
    }
    fn modify(
        &self,
        _: &str,
        modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        let mut writes = self.writes.lock().unwrap();
        *writes += 1;
        let current = self.current.lock().unwrap().clone();
        let next = modify(Some(&current))?;
        if *writes == 1 {
            self.entered.set(());
            self.release.wait();
        }
        *self.current.lock().unwrap() = next.clone();
        if *writes == 1 {
            self.committed.set(());
        }
        Ok(next)
    }
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        Ok(vec![(CODEX.to_owned(), self.current.lock().unwrap().clone())])
    }
    fn delete(&self, _: &str) -> Result<(), PiError> {
        Err(error("unused"))
    }
}

/// ts: the operation deadline releases a stalled credential write for a new refresh
#[test]
fn the_operation_deadline_releases_a_stalled_credential_write_for_a_new_refresh() {
    let credentials = Arc::new(StalledWriteStore {
        current: Mutex::new(expired()),
        writes: Mutex::new(0),
        entered: Deferred::new(),
        release: Deferred::new(),
        committed: Deferred::new(),
    });
    let first_rotation = fresh("first-rotated-access");
    let calls = Arc::new(AtomicUsize::new(0));
    let (counted, first, second) = (calls.clone(), first_rotation.clone(), fresh("second-rotated-access"));
    let refresh =
        refreshing(move || Ok(if counted.fetch_add(1, SeqCst) == 0 { first.clone() } else { second.clone() }));
    let service = service_with(credentials.clone(), refresh, stopping(), impatient());

    let attempt = preflight(&service);
    credentials.entered.wait();
    assert_eq!(code(attempt.join().unwrap()), CodexRuntimeErrorCode::TemporarilyUnavailable);
    pause(OPERATION_TIMEOUT);
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);
    assert_eq!(calls.load(SeqCst), 2);

    credentials.release.set(());
    credentials.committed.wait();
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(first_rotation));
    assert_eq!(calls.load(SeqCst), 2);
}

/// ts: a valid late rotation repairs a retry that rejected the consumed old token
#[test]
fn a_valid_late_rotation_repairs_a_retry_that_rejected_the_consumed_old_token() {
    let credentials = store(Some(expired()));
    let (refresh, first, calls) = first_refresh_held(Err(error("invalid_grant")));
    let service = service_with(credentials.clone(), refresh, stopping(), impatient());
    let recovered = Deferred::new();
    let (seen, failed) = (recovered.clone(), AtomicBool::new(false));
    let _unsubscribe = service.on_status_change(move |needs_attention| {
        if needs_attention {
            failed.store(true, SeqCst);
        } else if failed.load(SeqCst) {
            seen.set(());
        }
    });
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);
    pause(OPERATION_TIMEOUT);
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::SignInNeedsAttention);
    assert!(needs_attention(&service));

    let late = fresh("late-rotated-access");
    first.set(Ok(late.clone()));
    recovered.wait();
    assert_eq!(credentials.read(CODEX).unwrap(), Some(late));
    assert!(!needs_attention(&service));
    assert_eq!(service.prepare_runtime_model(SOL, None).unwrap().id, SOL);
    assert_eq!(calls.load(SeqCst), 2);
}

/// `toAuth` answers scripted per call: `(oauth, calls)`.
#[allow(clippy::type_complexity, reason = "one test fixture")]
fn scripted_auth(answers: Vec<Deferred<Result<Value, PiError>>>) -> (OAuthAuth, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let oauth = authorizing(move |credential| {
        let call = counted.fetch_add(1, SeqCst);
        match answers.get(call) {
            Some(answer) => answer.wait(),
            None => Ok(json!({ "apiKey": credential.get("access").cloned().unwrap() })),
        }
    });
    (oauth, calls)
}

fn key(access: &str) -> Result<Value, PiError> {
    Ok(json!({ "apiKey": access }))
}

/// ts: logout invalidates an auth preflight before the old token can dispatch
#[test]
fn logout_invalidates_an_auth_preflight_before_the_old_token_can_dispatch() {
    let pending = Deferred::new();
    let (oauth, calls) = scripted_auth(vec![pending.clone()]);
    let sent = Arc::new(AtomicUsize::new(0));
    let service = service_with(
        store(Some(fresh("old-access"))),
        oauth,
        pi_order_stream(sent.clone()),
        CodexProviderOptions::default(),
    );
    let stream = service.stream_simple(&sol(), &Context::default(), &CodexStreamOptions::default());
    eventually("the sign-in check starts", || calls.load(SeqCst) == 1);
    service.logout().unwrap();
    pending.set(key("old-access"));
    let result = stream.result().unwrap();
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(result.error_message.unwrap().contains("Sign in with ChatGPT"));
    assert_eq!(sent.load(SeqCst), 0);
}

/// ts: account switch escapes a stalled header hook and dispatches only the replacement token
#[test]
fn account_switch_escapes_a_stalled_header_hook_and_dispatches_only_the_replacement_token() {
    let keys = Arc::new(Mutex::new(Vec::new()));
    let seen = keys.clone();
    let service = streaming(
        &store(Some(fresh("old-access"))),
        Arc::new(move |model, _, options| {
            seen.lock().unwrap().push(options.request.options.api_key.clone().unwrap());
            Ok(terminal(model, options, StopReason::Stop, None))
        }),
    );
    let (started, release) = (Deferred::new(), Deferred::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let options = CodexStreamOptions {
        transform_headers: Some(Arc::new({
            let (started, release, calls) = (started.clone(), release.clone(), calls.clone());
            move |headers| {
                if calls.fetch_add(1, SeqCst) == 0 {
                    started.set(());
                    release.wait();
                }
                Ok(headers)
            }
        })),
        ..CodexStreamOptions::default()
    };
    let stream = service.stream_simple(&sol(), &Context::default(), &options);
    started.wait();
    service.commit_credential(&fresh("replacement-access")).unwrap();
    assert_eq!(stream.result().unwrap().stop_reason, StopReason::Stop);
    release.set(());
    pause(Duration::from_millis(50));
    assert_eq!(*keys.lock().unwrap(), ["replacement-access"]);
    assert_eq!(calls.load(SeqCst), 2);
}

/// ts: account switch escapes a stalled payload hook without a stale handshake
#[test]
fn account_switch_escapes_a_stalled_payload_hook_without_a_stale_handshake() {
    let sent = Arc::new(AtomicUsize::new(0));
    let service = streaming(&store(Some(fresh("old-account"))), pi_order_stream(sent.clone()));
    let (started, release) = (Deferred::new(), Deferred::new());
    let mut options = CodexStreamOptions { transport: Some(CodexTransport::Websocket), ..Default::default() };
    options.request.on_payload = Some(Arc::new({
        let (started, release) = (started.clone(), release.clone());
        move |payload: &Value, _: &Model| {
            started.set(());
            release.wait();
            Some(payload.clone())
        }
    }));
    let stream = service.stream_simple(&sol(), &Context::default(), &options);
    started.wait();
    service.commit_credential(&fresh("replacement-account")).unwrap();
    assert_eq!(stream.result().unwrap().stop_reason, StopReason::Aborted);
    release.set(());
    pause(Duration::from_millis(50));
    assert_eq!(sent.load(SeqCst), 0);
}

fn cancellable_preflight(
    service: &CodexProviderService,
) -> (CancelToken, thread::JoinHandle<Result<Model, CodexRuntimeError>>) {
    let signal = CancelToken::new();
    let (service, request) = (service.clone(), signal.clone());
    (signal, in_background(move || service.prepare_runtime_model(SOL, Some(&request))))
}

/// ts: cancelled stalled refresh releases the caller and does not block account recovery
#[test]
fn cancelled_stalled_refresh_releases_the_caller_and_does_not_block_account_recovery() {
    let credentials = store(Some(expired()));
    let (refresh, started, result, _) = held_refresh();
    let service = service(&credentials, refresh);
    let (signal, attempt) = cancellable_preflight(&service);
    started.wait();
    signal.abort();
    assert_eq!(code(attempt.join().unwrap()), CodexRuntimeErrorCode::RequestCancelled);

    let replacement = fresh("replacement-access");
    service.commit_credential(&replacement).unwrap();
    result.set(Ok(fresh("late-stale-access")));
    pause(Duration::from_millis(50));
    assert_eq!(credentials.read(CODEX).unwrap(), Some(replacement));
}

/// ts: a successful refresh persists even when its only caller cancels
#[test]
fn a_successful_refresh_persists_even_when_its_only_caller_cancels() {
    let credentials = store(Some(expired()));
    let (refresh, started, result, _) = held_refresh();
    let observed = Deferred::new();
    let seen = observed.clone();
    let options = CodexProviderOptions {
        cleanup_sessions: Arc::new(move || {
            seen.set(());
            Ok(())
        }),
        ..CodexProviderOptions::default()
    };
    let service = service_with(credentials.clone(), refresh, stopping(), options);
    let (signal, attempt) = cancellable_preflight(&service);
    started.wait();
    signal.abort();
    assert_eq!(code(attempt.join().unwrap()), CodexRuntimeErrorCode::RequestCancelled);
    let rotated = fresh("rotated-after-cancel");
    result.set(Ok(rotated.clone()));
    observed.wait();
    assert_eq!(credentials.read(CODEX).unwrap(), Some(rotated));
    assert!(!needs_attention(&service));
}

/// ts: auth refresh has a safe deadline and credential cleanup failures stay non-transactional
#[test]
fn auth_refresh_has_a_safe_deadline_and_credential_cleanup_failures_stay_non_transactional() {
    let (refresh, _, result, _) = held_refresh();
    let cleanups = Arc::new(AtomicUsize::new(0));
    let counted = cleanups.clone();
    let options = CodexProviderOptions {
        cleanup_sessions: Arc::new(move || {
            counted.fetch_add(1, SeqCst);
            Err("unrelated cleanup failed".to_owned())
        }),
        auth_timeout: AUTH_TIMEOUT,
        ..CodexProviderOptions::default()
    };
    let service = service_with(store(Some(expired())), refresh, stopping(), options);
    assert_eq!(code(service.prepare_runtime_model(SOL, None)), CodexRuntimeErrorCode::TemporarilyUnavailable);
    assert!(!needs_attention(&service));
    service.commit_credential(&fresh("replacement-access")).unwrap();
    service.logout().unwrap();
    result.set(Ok(fresh("late-stale-access")));
    pause(Duration::from_millis(50));
    assert_eq!(cleanups.load(SeqCst), 2);
    assert!(!service.snapshot().unwrap().configured);
}

/// ts: marks a successful-preflight credential unhealthy when the Codex backend returns 401
#[test]
fn marks_a_successful_preflight_credential_unhealthy_when_the_codex_backend_returns_401() {
    let service = streaming(
        &store(Some(fresh("unexpired-but-revoked"))),
        Arc::new(|model, _, options| Ok(completed(model, options, 401))),
    );
    let changes = Arc::new(Mutex::new(Vec::new()));
    let seen = changes.clone();
    let _unsubscribe = service.on_status_change(move |needs_attention| seen.lock().unwrap().push(needs_attention));
    service.prepare_runtime_model(SOL, None).unwrap();
    let mut options = CodexStreamOptions::default();
    options.request.options.session_id = Some("chat-auth-rejected".to_owned());
    assert_eq!(run(&service, &options).stop_reason, StopReason::Error);
    assert!(needs_attention(&service));
    assert_eq!(*changes.lock().unwrap(), [true]);
}

/// ts: keeps backend rejection sticky until the current credential receives a successful response
#[test]
fn keeps_backend_rejection_sticky_until_the_current_credential_receives_a_successful_response() {
    let statuses = Mutex::new(VecDeque::from([401, 200]));
    let service = streaming(
        &store(Some(fresh("locally-valid"))),
        Arc::new(move |model, _, options| {
            Ok(completed(model, options, statuses.lock().unwrap().pop_front().unwrap_or(500)))
        }),
    );
    run(&service, &CodexStreamOptions::default());
    assert!(needs_attention(&service));
    service.prepare_runtime_model(SOL, None).unwrap();
    assert!(needs_attention(&service));
    run(&service, &CodexStreamOptions::default());
    assert!(!needs_attention(&service));
}

/// ts: observes WebSocket auth rejection and recovery without an HTTP response callback
#[test]
fn observes_web_socket_auth_rejection_and_recovery_without_an_http_response_callback() {
    let calls = AtomicUsize::new(0);
    let service = streaming(
        &store(Some(fresh("locally-valid"))),
        Arc::new(move |model, _, options| {
            Ok(match calls.fetch_add(1, SeqCst) {
                0 => terminal(model, options, StopReason::Error, Some("Failed to extract accountId from token")),
                _ => terminal(model, options, StopReason::Stop, None),
            })
        }),
    );
    let options = CodexStreamOptions { transport: Some(CodexTransport::Websocket), ..Default::default() };
    run(&service, &options);
    assert!(needs_attention(&service));
    run(&service, &options);
    assert!(!needs_attention(&service));
}

/// ts: isolated Codex preserves a closed auth-failure hint after sanitizing provider text
#[test]
fn isolated_codex_preserves_a_closed_auth_failure_hint_after_sanitizing_provider_text() {
    let service = service(&store(Some(fresh("locally-valid"))), oauth());
    let model = service.prepare_runtime_model(SOL, None).unwrap();
    let prepared = service.prepare_isolated_stream(&model, &CodexStreamOptions::default()).unwrap();
    let sanitized = message(&model, StopReason::Error, Some("The isolated provider request failed."));
    prepared.observe_result(&sanitized, false);
    assert!(!needs_attention(&service));
    prepared.observe_result(&sanitized, true);
    assert!(needs_attention(&service));
}

/// ts: applies resolved Codex auth and caller transforms once to the native provider stream
#[test]
fn applies_resolved_codex_auth_and_caller_transforms_once_to_the_native_provider_stream() {
    let captured = Arc::new(Mutex::new(None));
    let seen = captured.clone();
    let service = service_with(
        store(Some(fresh("resolved-access"))),
        authorizing(|_| {
            Ok(json!({
                "apiKey": "resolved-access",
                "baseUrl": "https://auth.example.test/codex",
                "headers": { "Authorization": "Bearer resolved", "X-Base": "base" },
            }))
        }),
        Arc::new(move |model, _, options| {
            assert!(options.transform_headers.is_none(), "the provider must not transform again");
            *seen.lock().unwrap() = Some((model.clone(), options.request.clone()));
            Ok(terminal(model, options, StopReason::Stop, None))
        }),
        CodexProviderOptions::default(),
    );
    let mut options = CodexStreamOptions {
        transform_headers: Some(Arc::new(|mut headers| {
            headers.push(("X-Transformed".to_owned(), Some("yes".to_owned())));
            Ok(headers)
        })),
        ..Default::default()
    };
    options.request.options.headers =
        vec![("authorization".to_owned(), None), ("X-Caller".to_owned(), Some("caller".to_owned()))];
    options.request.env = json!({ "REGION": "two" }).as_object().cloned();
    run(&service, &options);

    let (model, request) = captured.lock().unwrap().take().unwrap();
    assert_eq!(model.base_url, "https://auth.example.test/codex");
    assert_eq!(request.options.api_key.as_deref(), Some("resolved-access"));
    let headers: Vec<(&str, Option<&str>)> =
        request.options.headers.iter().map(|(name, value)| (name.as_str(), value.as_deref())).collect();
    assert_eq!(
        headers,
        [
            ("X-Base", Some("base")),
            ("authorization", None),
            ("X-Caller", Some("caller")),
            ("X-Transformed", Some("yes"))
        ]
    );
    assert_eq!(request.env, json!({ "REGION": "two" }).as_object().cloned());
}

/// A service that records each request's transport: `(service, transports, WebSocket, env)`.
#[allow(clippy::type_complexity, reason = "one test fixture")]
fn recording_transports()
-> (CodexProviderService, Arc<Mutex<Vec<CodexTransport>>>, Arc<AtomicBool>, Arc<Mutex<EnvSnapshot>>) {
    let transports = Arc::new(Mutex::new(Vec::new()));
    let web_socket = Arc::new(AtomicBool::new(true));
    let env = Arc::new(Mutex::new(EnvSnapshot::empty()));
    let (seen, available, current) = (transports.clone(), web_socket.clone(), env.clone());
    let service = service_with(
        store(Some(fresh("resolved-access"))),
        oauth(),
        Arc::new(move |model, _, options| {
            seen.lock().unwrap().push(options.transport.unwrap());
            Ok(terminal(model, options, StopReason::Stop, None))
        }),
        CodexProviderOptions {
            web_socket_available: Arc::new(move || available.load(SeqCst)),
            env: Arc::new(move || current.lock().unwrap().clone()),
            ..CodexProviderOptions::default()
        },
    );
    (service, transports, web_socket, env)
}

fn over(transport: Option<CodexTransport>) -> CodexStreamOptions {
    CodexStreamOptions { transport, ..Default::default() }
}

/// ts: in-process Codex requests use a WebSocket where the runtime has one, and HTTP otherwise
#[test]
fn in_process_codex_requests_use_a_web_socket_where_the_runtime_has_one_and_http_otherwise() {
    let (service, transports, web_socket, _) = recording_transports();
    run(&service, &over(Some(CodexTransport::Auto)));
    run(&service, &over(Some(CodexTransport::WebsocketCached)));
    run(&service, &over(None));
    run(&service, &over(Some(CodexTransport::Sse)));
    let isolated = service.prepare_isolated_stream(&sol(), &over(Some(CodexTransport::Auto))).unwrap();
    web_socket.store(false, SeqCst);
    run(&service, &over(Some(CodexTransport::Auto)));

    use CodexTransport::{Sse, Websocket};
    assert_eq!(*transports.lock().unwrap(), [Websocket, Websocket, Websocket, Sse, Sse]);
    assert_eq!(isolated.options.transport, Some(Sse));
}

/// ts: in-process Codex requests stay on HTTP while a proxy is configured for the Codex host
#[test]
fn in_process_codex_requests_stay_on_http_while_a_proxy_is_configured_for_the_codex_host() {
    let (service, transports, _, env) = recording_transports();
    for variables in [
        vec![("HTTPS_PROXY", "http://proxy.invalid:3128")],
        vec![("HTTPS_PROXY", "socks5://proxy.invalid:1080")],
        vec![("HTTPS_PROXY", "http://proxy.invalid:3128"), ("NO_PROXY", "chatgpt.com")],
    ] {
        *env.lock().unwrap() = EnvSnapshot::from_pairs(variables);
        run(&service, &over(Some(CodexTransport::Auto)));
    }
    use CodexTransport::{Sse, Websocket};
    assert_eq!(*transports.lock().unwrap(), [Sse, Sse, Websocket]);
}

/// ts: ignores a stale request rejection after Pi automatically rotates OAuth
#[test]
fn ignores_a_stale_request_rejection_after_pi_automatically_rotates_oauth() {
    let start = now();
    let clock = Arc::new(AtomicI64::new(start));
    let credentials = store(Some(oauth_credential("old-access", "old-refresh", start + 120_000)));
    let rotated = oauth_credential("rotated-access", "rotated-refresh", start + 240_000);
    let refreshed = rotated.clone();
    let (events, receiver) = mpsc::channel();
    let source = Mutex::new(Some(receiver));
    let started = Deferred::new();
    let keys = Arc::new(Mutex::new(Vec::new()));
    let stream: Arc<CodexStream> = Arc::new({
        let (started, keys) = (started.clone(), keys.clone());
        move |_, _, options| {
            keys.lock().unwrap().push(options.request.options.api_key.clone().unwrap());
            started.set(());
            let receiver = source.lock().unwrap().take().expect("one request");
            Ok(EventStream::new(receiver, options.request.abort.clone().unwrap()))
        }
    });
    let cleanups = Arc::new(AtomicUsize::new(0));
    let (counted, time) = (cleanups.clone(), clock.clone());
    let options = CodexProviderOptions {
        cleanup_sessions: Arc::new(move || {
            counted.fetch_add(1, SeqCst);
            Ok(())
        }),
        now_ms: Arc::new(move || time.load(SeqCst)),
        ..CodexProviderOptions::default()
    };
    let service = service_with(credentials.clone(), refreshing(move || Ok(refreshed.clone())), stream, options);
    let model = service.prepare_runtime_model(SOL, None).unwrap();
    let stale = service.stream_simple(&model, &Context::default(), &over(Some(CodexTransport::Websocket)));
    started.wait();

    clock.fetch_add(60_001, SeqCst);
    service.prepare_runtime_model(SOL, None).unwrap();
    assert_eq!(cleanups.load(SeqCst), 1);
    let rejected = message(&model, StopReason::Error, Some("Unauthorized: expired token"));
    events.send(AssistantMessageEvent::Error { reason: StopReason::Error, error: rejected }).unwrap();
    stale.result().unwrap();

    assert_eq!(*keys.lock().unwrap(), ["old-access"]);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(rotated));
    assert!(!needs_attention(&service));
}

/// ts: rechecks OAuth on tool follow-up turns and reports refresh failure with safe copy
#[test]
fn rechecks_oauth_on_tool_follow_up_turns_and_reports_refresh_failure_with_safe_copy() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let service = service_with(
        store(Some(fresh("current-access"))),
        authorizing(move |_| match counted.fetch_add(1, SeqCst) {
            2 => Err(error("invalid_grant with raw-secret")),
            _ => key("current-access"),
        }),
        Arc::new(|model, _, options| Ok(completed(model, options, 200))),
        CodexProviderOptions::default(),
    );
    service.prepare_runtime_model(SOL, None).unwrap();
    assert_eq!(run(&service, &CodexStreamOptions::default()).stop_reason, StopReason::Stop);
    let follow_up = run(&service, &CodexStreamOptions::default());
    assert_eq!(calls.load(SeqCst), 3);
    assert_eq!(follow_up.stop_reason, StopReason::Error);
    let shown = follow_up.error_message.unwrap();
    assert!(!shown.contains("raw-secret"));
    assert!(shown.contains("sign-in needs attention"));
    assert!(needs_attention(&service));
}

/// ts: returns Pi-authoritative capabilities and rejects unknown runtime models
#[test]
fn returns_pi_authoritative_capabilities_and_rejects_unknown_runtime_models() {
    let service = service(&store(None), oauth());
    let info = service.model_info(SOL).unwrap();
    assert_eq!(info.id, SOL);
    assert_eq!(info.vision, Some(true));
    assert_eq!(info.tool_call, Some(true));
    assert_eq!(info.reasoning, Some(true));
    assert!(info.matched);
    assert_eq!(info.context_length, Some(272_000.0));
    assert_eq!(code(service.prepare_runtime_model("not-a-codex-model", None)), CodexRuntimeErrorCode::ModelUnavailable);
}

/// ts: an in-flight preflight rebinds to a newly committed credential
#[test]
fn an_in_flight_preflight_rebinds_to_a_newly_committed_credential() {
    let credentials = store(Some(fresh("old-access")));
    let pending = Deferred::new();
    let (oauth, calls) = scripted_auth(vec![pending.clone()]);
    let service = service(&credentials, oauth);
    let stale = preflight(&service);
    eventually("the sign-in check starts", || calls.load(SeqCst) == 1);
    let replacement = fresh("replacement-access");
    service.commit_credential(&replacement).unwrap();
    pending.set(key("old-access"));
    assert_eq!(stale.join().unwrap().unwrap().id, SOL);
    assert_eq!(credentials.read(CODEX).unwrap(), Some(replacement));
    assert_eq!(calls.load(SeqCst), 2);
    assert!(!needs_attention(&service));
}

/// ts: a failed credential commit does not discard an in-flight auth failure
#[test]
fn a_failed_credential_commit_does_not_discard_an_in_flight_auth_failure() {
    let current = fresh("current-access");
    let (pending_auth, pending_commit) = (Deferred::new(), Deferred::<Result<Credential, PiError>>::new());
    let commit = pending_commit.clone();
    let credentials = Arc::new(ScriptedStore {
        read: Box::new(move || Ok(Some(current.clone()))),
        modify: Box::new(move || commit.wait()),
    });
    let (oauth, calls) = scripted_auth(vec![pending_auth.clone()]);
    let service = service_with(credentials, oauth, stopping(), CodexProviderOptions::default());
    let attempt = preflight(&service);
    eventually("the sign-in check starts", || calls.load(SeqCst) == 1);
    let committing = {
        let service = service.clone();
        in_background(move || service.commit_credential(&fresh("replacement-access")))
    };
    pending_auth.set(Err(error("invalid_grant")));
    attempt.join().unwrap().unwrap_err();
    pending_commit.set(Err(error("credential write failed")));
    assert_eq!(committing.join().unwrap().unwrap_err().message, "credential write failed");
    assert!(needs_attention(&service));
}

/// A collection whose sign-out waits for the test.
struct HeldLogout(PiCodexModels, Deferred<Result<(), PiError>>);

impl CodexModels for HeldLogout {
    fn oauth(&self) -> Option<OAuthAuth> {
        self.0.oauth()
    }
    fn stream(&self) -> Arc<CodexStream> {
        self.0.stream()
    }
    fn models(&self) -> Vec<Model> {
        self.0.models()
    }
    fn signed_in(&self) -> Result<bool, PiError> {
        self.0.signed_in()
    }
    fn logout(&self) -> Result<(), PiError> {
        self.1.wait()
    }
}

/// ts: a failed logout does not discard an in-flight auth failure
#[test]
fn a_failed_logout_does_not_discard_an_in_flight_auth_failure() {
    let credentials = store(Some(fresh("current-access")));
    let (pending_auth, pending_logout) = (Deferred::new(), Deferred::new());
    let (oauth, calls) = scripted_auth(vec![pending_auth.clone()]);
    let models = PiCodexModels { credentials: credentials.clone(), oauth, stream: stopping() };
    let service = CodexProviderService::new(
        Arc::new(HeldLogout(models, pending_logout.clone())),
        credentials,
        CodexProviderOptions::default(),
    )
    .unwrap();
    let attempt = preflight(&service);
    eventually("the sign-in check starts", || calls.load(SeqCst) == 1);
    let leaving = {
        let service = service.clone();
        in_background(move || service.logout())
    };
    pending_auth.set(Err(error("invalid_grant")));
    attempt.join().unwrap().unwrap_err();
    pending_logout.set(Err(error("credential delete failed")));
    assert_eq!(leaving.join().unwrap().unwrap_err().message, "credential delete failed");
    assert!(needs_attention(&service));
}

/// Two checks in flight, older first: `(service, older, newer, their answers)`.
#[allow(clippy::type_complexity, reason = "one test fixture")]
fn two_checks() -> (
    CodexProviderService,
    [thread::JoinHandle<Result<Model, CodexRuntimeError>>; 2],
    [Deferred<Result<Value, PiError>>; 2],
) {
    let answers = [Deferred::new(), Deferred::new()];
    let (oauth, calls) = scripted_auth(answers.to_vec());
    let service = service(&store(Some(fresh("current-access"))), oauth);
    let older = preflight(&service);
    eventually("the older check starts", || calls.load(SeqCst) == 1);
    let newer = preflight(&service);
    eventually("the newer check starts", || calls.load(SeqCst) == 2);
    (service, [older, newer], answers)
}

/// ts: an older success cannot clear a newer request-time auth failure
#[test]
fn an_older_success_cannot_clear_a_newer_request_time_auth_failure() {
    let (service, [older, newer], [first, second]) = two_checks();
    second.set(Err(error("invalid_grant")));
    newer.join().unwrap().unwrap_err();
    first.set(key("current-access"));
    assert_eq!(older.join().unwrap().unwrap().id, SOL);
    assert!(needs_attention(&service));
}

/// ts: a completed older auth failure remains visible while a newer check is pending
#[test]
fn a_completed_older_auth_failure_remains_visible_while_a_newer_check_is_pending() {
    let (service, [older, newer], [first, second]) = two_checks();
    first.set(Err(error("invalid_grant")));
    older.join().unwrap().unwrap_err();
    assert!(needs_attention(&service));
    second.set(key("current-access"));
    assert_eq!(newer.join().unwrap().unwrap().id, SOL);
    assert!(!needs_attention(&service));
}

/// Stops a request while `hook` never answers.
fn cancel_while_stalled(hook: &str) {
    let sent = Arc::new(AtomicUsize::new(0));
    let service = streaming(&store(Some(fresh("account"))), pi_order_stream(sent.clone()));
    let (started, release) = (Deferred::new(), Deferred::new());
    let stall = {
        let (started, release) = (started.clone(), release.clone());
        move || {
            started.set(());
            release.wait();
        }
    };
    let signal = CancelToken::new();
    let mut options = CodexStreamOptions { signal: Some(signal.clone()), ..Default::default() };
    match hook {
        "transformHeaders" => {
            options.transform_headers = Some(Arc::new(move |_| {
                stall();
                Err("late hook rejection".to_owned())
            }));
        }
        "onPayload" => {
            options.request.on_payload = Some(Arc::new(move |_: &Value, _: &Model| {
                stall();
                None
            }));
        }
        _ => options.on_response = Some(Arc::new(move |_, _| stall())),
    }
    let stream = service.stream_simple(&sol(), &Context::default(), &options);
    started.wait();
    signal.abort();
    let result = stream.result().unwrap();
    let expected = if hook == "transformHeaders" { StopReason::Error } else { StopReason::Aborted };
    assert_eq!(result.stop_reason, expected);
    let requests = usize::from(hook == "onResponse");
    assert_eq!(sent.load(SeqCst), requests);
    release.set(());
    pause(Duration::from_millis(50));
    assert_eq!(sent.load(SeqCst), requests);
    assert!(!needs_attention(&service));
}

/// ts: cancelling a stalled Codex ${hook} hook settles before its late rejection
#[test]
fn cancelling_a_stalled_codex_hook_settles_before_its_late_rejection() {
    for hook in ["transformHeaders", "onPayload", "onResponse"] {
        cancel_while_stalled(hook);
    }
}

/// Aborting the returned stream, as a turn's Stop does, reaches a request that is still waiting.
#[test]
fn aborting_the_returned_stream_stops_a_stalled_request() {
    let sent = Arc::new(AtomicUsize::new(0));
    let service = streaming(&store(Some(fresh("account"))), pi_order_stream(sent.clone()));
    let (started, release) = (Deferred::new(), Deferred::<()>::new());
    let mut options = CodexStreamOptions::default();
    options.request.on_payload = Some(Arc::new({
        let (started, release) = (started.clone(), release.clone());
        move |_: &Value, _: &Model| {
            started.set(());
            release.wait();
            None
        }
    }));
    let stream = service.stream_simple(&sol(), &Context::default(), &options);
    started.wait();
    stream.abort_handle().abort();
    assert_eq!(stream.result().unwrap().stop_reason, StopReason::Aborted);
    assert_eq!(sent.load(SeqCst), 0);
    release.set(());
}
