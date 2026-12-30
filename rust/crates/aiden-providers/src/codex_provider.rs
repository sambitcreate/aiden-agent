//! `main/services/codex-provider.ts`: ChatGPT / Codex through Pi, with the sign-in checked and
//! refreshed before every request.
//!
//! A credential change (sign in, sign out, or a rotation Pi made elsewhere) starts a new
//! *generation*: whatever an older generation still has in flight is aborted, so an old account's
//! token is never sent after the switch. One refresh is shared by every request that needs it and
//! outlives them: the token server may already have rotated a one-time refresh token, so a late
//! result is still saved as long as the stored credential didn't change meanwhile.
//!
//! Waits follow the crate's thread-and-poll style: the work runs on its own thread and the caller
//! stops waiting when its signal, the generation or a deadline says so.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_pi_ai::event::AssistantMessageEvent;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::StopReason;
use aiden_pi_ai::{AbortHandle, AssistantMessage, Context, EventStream, Model};
use aiden_provider_prefs::types::ModelInfo;

use crate::codex_auth_failure::is_codex_authentication_failure;
use crate::codex_transport::{CodexTransport, CodexTransportHost, in_process_codex_transport};
use crate::generation_runtime::OPENAI_CODEX_PROVIDER_ID;
use crate::pi_catalog_refresh::CredentialStore;
use crate::pi_metadata::codex_thinking_levels_for_model;
use crate::pi_remote_catalog::{
    CancelToken, Credential, OAuthAuth, PiError, credential_access, credential_expires, credential_type,
};
use crate::provider_list::{CodexModelSummary, CodexProviderSnapshot, Unsubscribe};
use crate::runtime::{AuthResult, RuntimeStreamOptions, header_pairs, merge_env, merge_headers};

/// The only API Codex models use.
const CODEX_API: &str = "openai-codex-responses";
/// How many times a request starts over because the credential changed under it.
const MAX_SUPERSEDED_AUTH_RETRIES: u32 = 2;
/// A token with less than this left is refreshed before the request.
const OAUTH_REFRESH_SKEW_MS: i64 = 60_000;
/// How often a waiter looks at its signals.
const SIGNAL_POLL: Duration = Duration::from_millis(5);
/// The store modifier's "leave it as it is" when nothing is stored.
const NOTHING_STORED: &str = "AidenCodexNothingStored";

/// `CodexRuntimeErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexRuntimeErrorCode {
    /// The model left the catalog.
    ModelUnavailable,
    /// The person stopped the request.
    RequestCancelled,
    /// Nobody is signed in.
    SignInRequired,
    /// ChatGPT rejected the sign-in.
    SignInNeedsAttention,
    /// The sign-in couldn't be checked right now.
    TemporarilyUnavailable,
}

impl CodexRuntimeErrorCode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModelUnavailable => "model_unavailable",
            Self::RequestCancelled => "request_cancelled",
            Self::SignInRequired => "sign_in_required",
            Self::SignInNeedsAttention => "sign_in_needs_attention",
            Self::TemporarilyUnavailable => "temporarily_unavailable",
        }
    }
}

/// `CodexRuntimeError`: what the person sees. Never carries provider text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexRuntimeError {
    /// The code.
    pub code: CodexRuntimeErrorCode,
    /// The sentence.
    pub message: &'static str,
}

impl std::fmt::Display for CodexRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for CodexRuntimeError {}

/// Why a step of a request's preparation ended.
#[derive(Debug, Clone)]
enum Failure {
    /// The request's own signal.
    Cancelled,
    /// A deadline.
    TimedOut(&'static str),
    /// The credential changed.
    Superseded,
    /// Already in the person's words.
    Runtime(CodexRuntimeError),
    /// Anything a dependency reported, with its causes.
    Other(String),
}

impl Failure {
    fn message(&self) -> String {
        match self {
            Self::Cancelled => "Codex request cancelled.".to_owned(),
            Self::TimedOut(message) => (*message).to_owned(),
            Self::Superseded => "Codex credential changed.".to_owned(),
            Self::Runtime(error) => error.message.to_owned(),
            Self::Other(message) => message.clone(),
        }
    }
}

impl From<PiError> for Failure {
    fn from(error: PiError) -> Self {
        let mut messages = vec![error.message.clone()];
        let mut cause = error.cause();
        while let Some(error) = cause {
            messages.push(error.message.clone());
            cause = error.cause();
        }
        Self::Other(messages.join("\n"))
    }
}

/// The last look at the request's headers. It may take its time.
pub type TransformHeaders =
    dyn Fn(Vec<(String, Option<String>)>) -> Result<Vec<(String, Option<String>)>, String> + Send + Sync;
/// `onResponse`: the HTTP status, before the body is read.
pub type CodexResponseHook = dyn Fn(u16, &Model) + Send + Sync;

/// One Codex request's options.
#[derive(Clone, Default)]
pub struct CodexStreamOptions {
    /// Pi's options, environment and payload hook. `abort` is the provider's own handle and is
    /// set by the service; cancel through `signal`.
    pub request: RuntimeStreamOptions,
    /// `signal`.
    pub signal: Option<CancelToken>,
    /// `transport`.
    pub transport: Option<CodexTransport>,
    /// `transformHeaders`: consumed by the service, never handed to the provider.
    pub transform_headers: Option<Arc<TransformHeaders>>,
    /// `onResponse`.
    pub on_response: Option<Arc<CodexResponseHook>>,
}

impl std::fmt::Debug for CodexStreamOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexStreamOptions")
            .field("request", &self.request)
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

/// The provider's `streamSimple`.
pub type CodexStream = dyn Fn(&Model, &Context, &CodexStreamOptions) -> Result<EventStream, String> + Send + Sync;

/// Pi's `Models` collection as far as Codex needs it.
pub trait CodexModels: Send + Sync {
    /// `getProvider("openai-codex").auth.oauth`.
    fn oauth(&self) -> Option<OAuthAuth>;
    /// `getProvider("openai-codex").streamSimple`.
    fn stream(&self) -> Arc<CodexStream>;
    /// `getModels("openai-codex")`.
    fn models(&self) -> Vec<Model>;
    /// `getModel("openai-codex", id)`.
    fn model(&self, id: &str) -> Option<Model> {
        self.models().into_iter().find(|model| model.id == id)
    }
    /// `checkAuth("openai-codex")?.type === "oauth"`.
    ///
    /// # Errors
    /// The credential store couldn't be read.
    fn signed_in(&self) -> Result<bool, PiError>;
    /// `logout("openai-codex")`.
    ///
    /// # Errors
    /// The credential store couldn't be written.
    fn logout(&self) -> Result<(), PiError>;
}

/// Pi's built-in Codex provider: the pinned catalog over a credential store.
#[derive(Clone)]
pub struct PiCodexModels {
    /// Pi's credential store.
    pub credentials: Arc<dyn CredentialStore>,
    /// The ChatGPT sign-in.
    pub oauth: OAuthAuth,
    /// The provider transport.
    pub stream: Arc<CodexStream>,
}

impl std::fmt::Debug for PiCodexModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiCodexModels").finish_non_exhaustive()
    }
}

impl CodexModels for PiCodexModels {
    fn oauth(&self) -> Option<OAuthAuth> {
        Some(self.oauth.clone())
    }
    fn stream(&self) -> Arc<CodexStream> {
        Arc::clone(&self.stream)
    }
    fn models(&self) -> Vec<Model> {
        aiden_pi_ai::catalog::pinned_models(OPENAI_CODEX_PROVIDER_ID)
    }
    fn signed_in(&self) -> Result<bool, PiError> {
        let stored = self.credentials.read(OPENAI_CODEX_PROVIDER_ID)?;
        Ok(stored.is_some_and(|stored| credential_type(&stored) == Some("oauth")))
    }
    fn logout(&self) -> Result<(), PiError> {
        self.credentials.delete(OPENAI_CODEX_PROVIDER_ID)
    }
}

/// The host's side of the service.
#[derive(Clone)]
pub struct CodexProviderOptions {
    /// `cleanupSessionResources`: closes cached Codex sockets, which Pi keys by session only.
    /// Best effort.
    pub cleanup_sessions: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    /// How long one request waits for a refresh.
    pub auth_timeout: Duration,
    /// How long a refresh holds the shared slot.
    pub refresh_operation_timeout: Duration,
    /// Times the waits.
    pub clock: Arc<dyn Clock>,
    /// Milliseconds since the epoch.
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// This build can open a Codex WebSocket.
    pub web_socket_available: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The environment the app captured at launch ([`crate::codex_transport::CODEX_PROXY_ENV`]).
    pub env: Arc<dyn Fn() -> EnvSnapshot + Send + Sync>,
}

impl std::fmt::Debug for CodexProviderOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexProviderOptions")
            .field("auth_timeout", &self.auth_timeout)
            .field("refresh_operation_timeout", &self.refresh_operation_timeout)
            .finish_non_exhaustive()
    }
}

impl Default for CodexProviderOptions {
    fn default() -> Self {
        Self {
            cleanup_sessions: Arc::new(|| Ok(())),
            auth_timeout: Duration::from_secs(15),
            refresh_operation_timeout: Duration::from_secs(60),
            clock: Arc::new(SystemClock::new()),
            now_ms: Arc::new(|| SystemClock::new().now_ms()),
            web_socket_available: Arc::new(|| false),
            env: Arc::new(EnvSnapshot::empty),
        }
    }
}

const SIGN_IN_REQUIRED: CodexRuntimeError = CodexRuntimeError {
    code: CodexRuntimeErrorCode::SignInRequired,
    message: "Sign in with ChatGPT in Settings → Models & Providers → Providers to use Codex.",
};

/// `CodexAuthAttempt`.
#[derive(Debug, Clone)]
struct Attempt {
    generation: u64,
    signal: CancelToken,
    id: u64,
}

/// A refresh's outcome, set once and read by everyone waiting for it.
type RefreshSlot = (Mutex<Option<Result<Option<Credential>, Failure>>>, Condvar);

/// `CodexRefreshOperation`.
#[derive(Clone)]
struct RefreshOperation {
    generation: u64,
    revision: String,
    deadline: Duration,
    slot: Arc<RefreshSlot>,
}

impl RefreshOperation {
    /// The first outcome wins.
    fn settle(&self, outcome: Result<Option<Credential>, Failure>) {
        let mut slot = lock(&self.slot.0);
        if slot.is_none() {
            *slot = Some(outcome);
            self.slot.1.notify_all();
        }
    }
    /// Still worth joining: neither settled nor past its deadline.
    fn is_open(&self, now: Duration) -> bool {
        now < self.deadline && lock(&self.slot.0).is_none()
    }
}

#[derive(Default)]
struct State {
    local_needs_attention: bool,
    remote_needs_attention: bool,
    generation: u64,
    generation_signal: CancelToken,
    latest_attempt: u64,
    latest_local_conclusion: u64,
    latest_remote_conclusion: u64,
    /// The stored credential's revision once one was looked at (`None` inside: signed out).
    observed_revision: Option<Option<String>>,
    refresh: Option<RefreshOperation>,
    listeners: BTreeMap<u64, Arc<dyn Fn(bool) + Send + Sync>>,
    next_listener: u64,
}

impl State {
    fn needs_attention(&self) -> bool {
        self.local_needs_attention || self.remote_needs_attention
    }

    fn advance_generation(&mut self) {
        self.generation_signal.abort();
        if let Some(refresh) = self.refresh.take() {
            refresh.settle(Err(Failure::Superseded));
        }
        self.generation += 1;
        self.generation_signal = CancelToken::new();
    }

    fn reset_attention(&mut self) {
        self.local_needs_attention = false;
        self.remote_needs_attention = false;
        self.latest_local_conclusion = 0;
        self.latest_remote_conclusion = 0;
    }

    /// Follows rotations the store saw without keeping another copy of the token. Returns
    /// whether the credential is a different one now.
    fn observe(&mut self, revision: Option<String>) -> bool {
        match &self.observed_revision {
            Some(observed) if *observed == revision => false,
            observed => {
                let changed = observed.is_some();
                self.observed_revision = Some(revision);
                if changed {
                    self.advance_generation();
                    self.reset_attention();
                }
                changed
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `credentialRevision`: identifies an OAuth credential without keeping it.
fn revision(credential: Option<&Credential>) -> Option<String> {
    let credential = credential.filter(|credential| credential_type(credential) == Some("oauth"))?;
    let text = |name: &str| credential.get(name).and_then(Value::as_str).unwrap_or_default();
    let expires = credential_expires(credential).unwrap_or_default();
    Some(aiden_fs::sha256::sha256_hex(format!("{}\0{}\0{expires}", text("access"), text("refresh")).as_bytes()))
}

/// Runs `task` on its own thread and waits for it, unless the request, the credential generation
/// or the deadline ends the wait first. What the task reports after that is dropped.
fn wait_for<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
    request: Option<&CancelToken>,
    generation: &CancelToken,
) -> Result<T, Failure> {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || done.send(task()).ok());
    loop {
        check_signals(request, generation)?;
        match result.recv_timeout(SIGNAL_POLL) {
            Ok(value) => return Ok(value),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Failure::Other("The request could not be prepared.".to_owned()));
            }
        }
    }
}

fn check_signals(request: Option<&CancelToken>, generation: &CancelToken) -> Result<(), Failure> {
    if request.is_some_and(CancelToken::is_aborted) {
        Err(Failure::Cancelled)
    } else if generation.is_aborted() {
        Err(Failure::Superseded)
    } else {
        Ok(())
    }
}

/// `oauth.toAuth`'s `{ apiKey, headers?, baseUrl? }`.
fn auth_result(auth: &Value, model: &Model) -> AuthResult {
    let text = |name: &str| auth.get(name).and_then(Value::as_str).map(str::to_owned);
    let headers = merge_headers(
        &header_pairs(auth.get("headers").and_then(Value::as_object)),
        &header_pairs(model.headers.as_ref()),
    );
    AuthResult {
        api_key: text("apiKey"),
        headers: (!headers.is_empty()).then(|| {
            headers.into_iter().map(|(name, value)| (name, value.map_or(Value::Null, Value::from))).collect::<Object>()
        }),
        base_url: text("baseUrl"),
        env: auth.get("env").and_then(Value::as_object).cloned(),
    }
}

fn summarize_model(model: &Model) -> Result<CodexModelSummary, String> {
    if model.api != CODEX_API {
        return Err(format!("Unexpected API for OpenAI Codex model \"{}\".", model.id));
    }
    Ok(CodexModelSummary {
        id: model.id.clone(),
        name: model.name.clone(),
        api: model.api.clone(),
        reasoning: model.reasoning,
        vision: model.accepts_images(),
        context_window: model.context_window,
        max_tokens: model.max_tokens,
        thinking_levels: codex_thinking_levels_for_model(model).into_iter().map(str::to_owned).collect(),
    })
}

/// `PreparedCodexIsolatedStream`: one request with its sign-in attached.
#[derive(Debug, Clone)]
pub struct PreparedCodexStream {
    /// The request model.
    pub model: Model,
    /// The provider's options, hooks fenced.
    pub options: CodexStreamOptions,
    /// Aborted by the request, and at once when signing in or out replaces the credential.
    pub signal: CancelToken,
    service: CodexProviderService,
    attempt: Attempt,
}

impl PreparedCodexStream {
    /// `observeResult`: learns from how the request ended whether ChatGPT accepts the sign-in.
    /// `authentication_failure` carries that verdict when the error text was replaced.
    pub fn observe_result(&self, result: &AssistantMessage, authentication_failure: bool) {
        match result.stop_reason {
            StopReason::Error => {
                if authentication_failure
                    || is_codex_authentication_failure(result.error_message.as_deref().unwrap_or_default())
                {
                    self.service.update_remote_attention(&self.attempt, true);
                }
            }
            StopReason::Aborted => {}
            _ => self.service.update_remote_attention(&self.attempt, false),
        }
    }
}

struct Inner {
    models: Arc<dyn CodexModels>,
    credentials: Arc<dyn CredentialStore>,
    options: CodexProviderOptions,
    state: Mutex<State>,
}

/// `CodexProviderService`. Clones share one service.
#[derive(Clone)]
pub struct CodexProviderService(Arc<Inner>);

impl std::fmt::Debug for CodexProviderService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexProviderService").finish_non_exhaustive()
    }
}

impl CodexProviderService {
    /// # Errors
    /// Pi has no Codex sign-in.
    pub fn new(
        models: Arc<dyn CodexModels>,
        credentials: Arc<dyn CredentialStore>,
        options: CodexProviderOptions,
    ) -> Result<Self, String> {
        if models.oauth().is_none() {
            return Err("The installed Pi release does not provide OpenAI Codex OAuth.".to_owned());
        }
        Ok(Self(Arc::new(Inner { models, credentials, options, state: Mutex::new(State::default()) })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    fn oauth(&self) -> Result<OAuthAuth, Failure> {
        self.0.models.oauth().ok_or_else(|| Failure::Other("OpenAI Codex provider is unavailable.".to_owned()))
    }

    /// `snapshot()`.
    ///
    /// # Errors
    /// The credential store couldn't be read, or a catalog model isn't a Codex one.
    pub fn snapshot(&self) -> Result<CodexProviderSnapshot, String> {
        let configured = self.0.models.signed_in().map_err(|error| error.message)?;
        Ok(CodexProviderSnapshot {
            configured,
            needs_attention: configured && self.state().needs_attention(),
            models: self.0.models.models().iter().map(summarize_model).collect::<Result<_, _>>()?,
        })
    }

    /// `committedLogoutSnapshot()`: the status after signing out when a fresh check can't run.
    pub fn committed_logout_snapshot(&self) -> CodexProviderSnapshot {
        let models = self.0.models.models().iter().map(summarize_model).collect::<Result<_, _>>();
        CodexProviderSnapshot { configured: false, needs_attention: false, models: models.unwrap_or_default() }
    }

    /// `authenticate()`: signs in without saving anything; [`Self::commit_credential`] does.
    ///
    /// # Errors
    /// Whatever the sign-in reports.
    pub fn authenticate(&self) -> Result<Credential, PiError> {
        let oauth = self.0.models.oauth().ok_or_else(|| PiError {
            name: "Error".to_owned(),
            message: "OpenAI Codex provider is unavailable.".to_owned(),
            cause: None,
        })?;
        (oauth.login)()
    }

    /// `commitCredential()`: only after the sign-in can no longer be cancelled.
    ///
    /// # Errors
    /// The credential store couldn't be written; nothing else changes then.
    pub fn commit_credential(&self, credential: &Credential) -> Result<(), PiError> {
        self.0.credentials.modify(OPENAI_CODEX_PROVIDER_ID, &|_| Ok(credential.clone()))?;
        self.replace_credential(revision(Some(credential)));
        Ok(())
    }

    /// `logout()`.
    ///
    /// # Errors
    /// The credential store couldn't be written; nothing else changes then.
    pub fn logout(&self) -> Result<(), PiError> {
        self.0.models.logout()?;
        self.replace_credential(None);
        Ok(())
    }

    /// A sign-in or sign-out the person made: everyone is told, changed or not.
    fn replace_credential(&self, revision: Option<String>) {
        {
            let mut state = self.state();
            state.observed_revision = Some(revision);
            state.advance_generation();
            state.latest_attempt += 1;
            state.reset_attention();
        }
        self.cleanup_sessions();
        self.notify();
    }

    /// Closing cached sockets is best effort: the generation signal already stopped their
    /// requests, and a saved sign-in or sign-out must not look like it failed.
    fn cleanup_sessions(&self) {
        (self.0.options.cleanup_sessions)().ok();
    }

    /// `onStatusChange()`.
    pub fn on_status_change(&self, listener: impl Fn(bool) + Send + Sync + 'static) -> Unsubscribe {
        let mut state = self.state();
        let id = state.next_listener;
        state.next_listener += 1;
        state.listeners.insert(id, Arc::new(listener));
        drop(state);
        let service = Arc::downgrade(&self.0);
        Box::new(move || {
            if let Some(service) = service.upgrade() {
                lock(&service.state).listeners.remove(&id);
            }
        })
    }

    fn notify(&self) {
        let (needs_attention, listeners) = {
            let state = self.state();
            (state.needs_attention(), state.listeners.values().cloned().collect::<Vec<_>>())
        };
        for listener in listeners {
            listener(needs_attention);
        }
    }

    fn begin_attempt(&self) -> Attempt {
        let mut state = self.state();
        state.latest_attempt += 1;
        Attempt { generation: state.generation, signal: state.generation_signal.clone(), id: state.latest_attempt }
    }

    /// Takes a credential just read from the store for `attempt`: a rotation made elsewhere
    /// starts a new generation, which the attempt joins. A credential replaced since the read
    /// supersedes the attempt instead.
    fn adopt(&self, attempt: &mut Attempt, credential: Option<&Credential>) -> Result<(), Failure> {
        let (before, after, changed) = {
            let mut state = self.state();
            if attempt.signal.is_aborted() {
                return Err(Failure::Superseded);
            }
            let before = state.needs_attention();
            let changed = state.observe(revision(credential));
            attempt.generation = state.generation;
            attempt.signal = state.generation_signal.clone();
            (before, state.needs_attention(), changed)
        };
        self.after_observing(changed, before != after);
        Ok(())
    }

    fn after_observing(&self, changed: bool, health_changed: bool) {
        if changed {
            self.cleanup_sessions();
        }
        if health_changed {
            self.notify();
        }
    }

    fn update_local_attention(&self, attempt: &Attempt, needs_attention: bool) {
        self.conclude(attempt, |state| {
            if attempt.id >= state.latest_local_conclusion {
                state.latest_local_conclusion = attempt.id;
                state.local_needs_attention = needs_attention;
            }
        });
    }

    fn update_remote_attention(&self, attempt: &Attempt, needs_attention: bool) {
        self.conclude(attempt, |state| {
            if attempt.id >= state.latest_remote_conclusion {
                state.latest_remote_conclusion = attempt.id;
                state.remote_needs_attention = needs_attention;
            }
        });
    }

    /// Records what `attempt` learned, unless the credential it used is gone.
    fn conclude(&self, attempt: &Attempt, record: impl FnOnce(&mut State)) {
        let changed = {
            let mut state = self.state();
            if state.generation != attempt.generation {
                return;
            }
            let before = state.needs_attention();
            record(&mut state);
            before != state.needs_attention()
        };
        if changed {
            self.notify();
        }
    }

    /// The refresh for `credential` every request shares, started when none is running.
    fn refresh_operation(&self, credential: &Credential, attempt: &Attempt) -> Result<RefreshOperation, Failure> {
        let oauth = self.oauth()?;
        let revision = revision(Some(credential))
            .ok_or_else(|| Failure::Other("OpenAI Codex credential is unavailable.".to_owned()))?;
        let operation = {
            let mut state = self.state();
            if let Some(running) = &state.refresh
                && running.generation == attempt.generation
                && running.revision == revision
                && running.is_open(self.0.options.clock.monotonic())
            {
                return Ok(running.clone());
            }
            let operation = RefreshOperation {
                generation: attempt.generation,
                revision,
                deadline: self.0.options.clock.monotonic() + self.0.options.refresh_operation_timeout,
                slot: Arc::default(),
            };
            state.refresh = Some(operation.clone());
            operation
        };
        let (service, shared, credential, attempt) =
            (self.clone(), operation.clone(), credential.clone(), attempt.clone());
        std::thread::spawn(move || {
            let outcome = service.refresh_and_persist(&oauth, &credential, &shared);
            // A rejection that arrives after everyone left still proves the sign-in is broken.
            if let Err(error) = &outcome
                && is_codex_authentication_failure(&error.message())
            {
                service.update_local_attention(&attempt, true);
            }
            shared.settle(outcome);
        });
        Ok(operation)
    }

    /// Rotates the token and saves it, only over the credential it was made from.
    fn refresh_and_persist(
        &self,
        oauth: &OAuthAuth,
        credential: &Credential,
        operation: &RefreshOperation,
    ) -> Result<Option<Credential>, Failure> {
        let refreshed = (oauth.refresh)(credential)?;
        let stored = self.0.credentials.modify(OPENAI_CODEX_PROVIDER_ID, &|current| {
            let unchanged = self.state().generation == operation.generation
                && revision(current).as_deref() == Some(operation.revision.as_str());
            match current {
                _ if unchanged => Ok(refreshed.clone()),
                Some(current) => Ok(current.clone()),
                None => Err(PiError::named(NOTHING_STORED, "nothing is stored")),
            }
        });
        let persisted = match stored {
            Ok(stored) => (credential_type(&stored) == Some("oauth")).then_some(stored),
            Err(error) if error.name == NOTHING_STORED => None,
            Err(error) => return Err(error.into()),
        };
        let (changed, health_changed) = {
            let mut state = self.state();
            if state.generation != operation.generation {
                return Err(Failure::Superseded);
            }
            // Released first: this rotation starts a new generation and must not abort itself.
            // A late one aborts whichever newer retry with the old token is running.
            if state.refresh.as_ref().is_some_and(|running| Arc::ptr_eq(&running.slot, &operation.slot)) {
                state.refresh = None;
            }
            let before = state.needs_attention();
            (state.observe(revision(persisted.as_ref())), before != state.needs_attention())
        };
        self.after_observing(changed, health_changed);
        Ok(persisted)
    }

    /// Waits for the shared refresh as long as this request may. Leaving doesn't stop it.
    fn refresh_credential(
        &self,
        credential: &Credential,
        attempt: &Attempt,
        request: Option<&CancelToken>,
    ) -> Result<Option<Credential>, Failure> {
        let operation = self.refresh_operation(credential, attempt)?;
        let deadline = self.0.options.clock.monotonic() + self.0.options.auth_timeout;
        let mut slot = lock(&operation.slot.0);
        loop {
            check_signals(request, &attempt.signal)?;
            if let Some(outcome) = slot.as_ref() {
                return outcome.clone();
            }
            let now = self.0.options.clock.monotonic();
            if now >= operation.deadline {
                return Err(Failure::TimedOut("ChatGPT credential refresh operation timed out."));
            }
            if now >= deadline {
                return Err(Failure::TimedOut("ChatGPT credential refresh timed out."));
            }
            slot = operation.slot.1.wait_timeout(slot, SIGNAL_POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// `resolveRuntimeAuth()`: never holds the credential store across the token endpoint.
    fn resolve_auth(
        &self,
        model: &Model,
        attempt: &mut Attempt,
        request: Option<&CancelToken>,
    ) -> Result<Option<AuthResult>, Failure> {
        let oauth = self.oauth()?;
        let mut credential = self.read_credential(attempt, request)?;
        if let Some(stored) = &credential
            && (self.0.options.now_ms)() >= credential_expires(stored).unwrap_or_default() - OAUTH_REFRESH_SKEW_MS
        {
            credential = self.refresh_credential(stored, attempt, request)?;
            self.adopt(attempt, credential.as_ref())?;
        }
        let Some(credential) = credential else { return Ok(None) };
        let auth = wait_for(move || (oauth.to_auth)(&credential), request, &attempt.signal)??;
        check_signals(None, &attempt.signal)?;
        Ok(Some(auth_result(&auth, model)))
    }

    fn read_credential(
        &self,
        attempt: &mut Attempt,
        request: Option<&CancelToken>,
    ) -> Result<Option<Credential>, Failure> {
        let credentials = Arc::clone(&self.0.credentials);
        let stored = wait_for(move || credentials.read(OPENAI_CODEX_PROVIDER_ID), request, &attempt.signal)??;
        let credential = stored.filter(|stored| credential_type(stored) == Some("oauth"));
        self.adopt(attempt, credential.as_ref())?;
        Ok(credential)
    }

    /// `prepareRuntimeAuth()`: starts over when the credential changes meanwhile, and turns every
    /// other failure into one of the sentences the person may see.
    fn prepare_auth(&self, model: &Model, request: Option<&CancelToken>) -> Result<(Attempt, AuthResult), Failure> {
        let mut superseded = 0;
        loop {
            let mut attempt = self.begin_attempt();
            let error = match self.resolve_auth(model, &mut attempt, request) {
                Ok(auth) => {
                    self.update_local_attention(&attempt, false);
                    return auth.map(|auth| (attempt, auth)).ok_or(Failure::Runtime(SIGN_IN_REQUIRED));
                }
                Err(error) => error,
            };
            let cancelled = request.is_some_and(CancelToken::is_aborted);
            if matches!(error, Failure::Superseded) && superseded < MAX_SUPERSEDED_AUTH_RETRIES && !cancelled {
                superseded += 1;
                continue;
            }
            let (code, message) = if cancelled || matches!(error, Failure::Cancelled) {
                (CodexRuntimeErrorCode::RequestCancelled, "Codex request cancelled.")
            } else if matches!(error, Failure::Superseded) {
                (
                    CodexRuntimeErrorCode::TemporarilyUnavailable,
                    "Your ChatGPT sign-in changed while this request was starting. Try again.",
                )
            } else if is_codex_authentication_failure(&error.message()) {
                self.update_local_attention(&attempt, true);
                (
                    CodexRuntimeErrorCode::SignInNeedsAttention,
                    "Your ChatGPT sign-in needs attention. Sign in again in Settings → Models & Providers → Providers.",
                )
            } else {
                // A network failure or a deadline proves nothing: the last verdict stands.
                (
                    CodexRuntimeErrorCode::TemporarilyUnavailable,
                    "ChatGPT sign-in could not be refreshed right now. Check your connection and try again.",
                )
            };
            return Err(Failure::Runtime(CodexRuntimeError { code, message }));
        }
    }

    /// `getModel()`.
    pub fn model(&self, id: &str) -> Option<Model> {
        self.0.models.model(id)
    }

    /// `getModelInfo()`.
    pub fn model_info(&self, id: &str) -> Option<ModelInfo> {
        self.model(id).map(|model| ModelInfo {
            id: model.id.clone(),
            name: Some(model.name.clone()),
            vision: Some(model.accepts_images()),
            tool_call: Some(true),
            reasoning: Some(model.reasoning),
            open_weights: Some(false),
            context_length: Some(model.context_window),
            output_limit: Some(model.max_tokens),
            input_modalities: Some(model.input.clone()),
            metadata_source: "provider".to_owned(),
            matched: true,
            ..ModelInfo::default()
        })
    }

    /// `parseThinkingSelection()`: `(model id, level)` when that exact model offers the level.
    ///
    /// # Errors
    /// The sentence that names what is wrong.
    pub fn parse_thinking_selection(&self, model_id: &Value, level: &Value) -> Result<(String, &'static str), String> {
        let model_id = model_id.as_str().ok_or_else(|| "Invalid Codex model.".to_owned())?;
        let model = self
            .model(model_id)
            .filter(|model| model.reasoning)
            .ok_or_else(|| "This Codex model does not support thinking.".to_owned())?;
        let level = codex_thinking_levels_for_model(&model)
            .into_iter()
            .find(|offered| level.as_str() == Some(offered))
            .ok_or_else(|| "This thinking level is not supported by the selected Codex model.".to_owned())?;
        Ok((model_id.to_owned(), level))
    }

    /// The model of a request whose sign-in is only prepared as it is sent
    /// ([`Self::stream_simple`]), where Stop reaches it.
    ///
    /// # Errors
    /// Codex no longer has the model, or nobody is signed in.
    pub fn runtime_model(&self, id: &str) -> Result<Model, CodexRuntimeError> {
        let model = self.catalog_model(id)?;
        if matches!(self.0.models.signed_in(), Ok(false)) {
            return Err(SIGN_IN_REQUIRED);
        }
        Ok(model)
    }

    fn catalog_model(&self, id: &str) -> Result<Model, CodexRuntimeError> {
        self.model(id).ok_or(CodexRuntimeError {
            code: CodexRuntimeErrorCode::ModelUnavailable,
            message: "That Codex model is no longer available. Choose another model and try again.",
        })
    }

    /// `prepareRuntimeModel()`: checks the choice and the sign-in before a turn starts.
    ///
    /// # Errors
    /// What to tell the person.
    pub fn prepare_runtime_model(&self, id: &str, signal: Option<&CancelToken>) -> Result<Model, CodexRuntimeError> {
        let model = self.catalog_model(id)?;
        match self.prepare_auth(&model, signal) {
            Ok(_) => Ok(model),
            Err(Failure::Runtime(error)) => Err(error),
            Err(_) => Err(CodexRuntimeError {
                code: CodexRuntimeErrorCode::TemporarilyUnavailable,
                message: "ChatGPT sign-in could not be refreshed right now. Check your connection and try again.",
            }),
        }
    }

    /// `prepareIsolatedStream()`: one request's sign-in, read again right before it is handed
    /// out. Always HTTP: a worker can't keep a socket between requests.
    ///
    /// # Errors
    /// What to tell the person.
    pub fn prepare_isolated_stream(
        &self,
        model: &Model,
        options: &CodexStreamOptions,
    ) -> Result<PreparedCodexStream, String> {
        let request = options.signal.as_ref();
        let mut superseded = 0;
        loop {
            match self.prepare_stream(model, options) {
                Ok(prepared) => return Ok(prepared),
                Err(Failure::Superseded)
                    if superseded < MAX_SUPERSEDED_AUTH_RETRIES && !request.is_some_and(CancelToken::is_aborted) =>
                {
                    superseded += 1;
                }
                Err(error) => return Err(error.message()),
            }
        }
    }

    fn prepare_stream(&self, model: &Model, options: &CodexStreamOptions) -> Result<PreparedCodexStream, Failure> {
        let request = options.signal.as_ref();
        let (mut attempt, auth) = self.prepare_auth(model, request)?;
        let mut headers = merge_headers(&header_pairs(auth.headers.as_ref()), &options.request.options.headers);
        if let Some(transform) = options.transform_headers.clone() {
            headers = wait_for(move || transform(headers), request, &attempt.signal)?.map_err(Failure::Other)?;
        }
        let current = self.read_credential(&mut attempt, request)?;
        let access = current.as_ref().and_then(credential_access);
        if access.is_none() || access != auth.api_key.as_deref() {
            return Err(Failure::Superseded);
        }

        let mut model = model.clone();
        if let Some(base_url) = &auth.base_url {
            model.base_url.clone_from(base_url);
        }
        let signal = match request {
            Some(request) => request.with_link(attempt.signal.clone()),
            None => attempt.signal.clone(),
        };
        let abort = AbortHandle::new();
        let mut prepared = options.clone();
        prepared.transport = Some(CodexTransport::Sse);
        prepared.transform_headers = None;
        prepared.signal = Some(signal.clone());
        prepared.request.abort = Some(abort.clone());
        prepared.request.env = merge_env(auth.env.as_ref(), options.request.env.as_ref());
        prepared.request.options.headers = headers;
        if prepared.request.options.api_key.is_none() {
            prepared.request.options.api_key.clone_from(&auth.api_key);
        }
        // A hook that never answers must not hold Stop or an account switch.
        if let Some(hook) = options.request.on_payload.clone() {
            let (signal, abort) = (signal.clone(), abort.clone());
            let fenced: Arc<PayloadFn> = Arc::new(move |payload: &Value, model: &Model| {
                let (hook, payload, model) = (Arc::clone(&hook), payload.clone(), model.clone());
                let answer = wait_for(move || hook(&payload, &model), None, &signal);
                if answer.is_err() {
                    abort.abort();
                }
                answer.ok().flatten()
            });
            prepared.request.on_payload = Some(fenced);
        }
        prepared.on_response = Some({
            let (service, attempt, signal) = (self.clone(), attempt.clone(), signal.clone());
            let hook = options.on_response.clone();
            Arc::new(move |status: u16, model: &Model| {
                match status {
                    401 => service.update_remote_attention(&attempt, true),
                    200..300 => service.update_remote_attention(&attempt, false),
                    _ => {}
                }
                if let Some(hook) = hook.clone() {
                    let model = model.clone();
                    if wait_for(move || hook(status, &model), None, &signal).is_err() {
                        abort.abort();
                    }
                }
            })
        });
        Ok(PreparedCodexStream { model, options: prepared, signal, service: self.clone(), attempt })
    }

    /// `streamSimple`: checks the sign-in on every turn, and notices when ChatGPT rejects it. The
    /// stream is returned at once; a failed preparation is its error.
    pub fn stream_simple(&self, model: &Model, context: &Context, options: &CodexStreamOptions) -> EventStream {
        let (events, receiver) = mpsc::channel();
        let outer = AbortHandle::new();
        // The returned stream can be aborted too.
        let cancelled = CancelToken::new();
        let mut options = options.clone();
        options.signal = Some(match &options.signal {
            Some(signal) => signal.with_link(cancelled.clone()),
            None => cancelled.clone(),
        });
        let caller = options.request.abort.clone();
        let (service, model, context, stopped) = (self.clone(), model.clone(), context.clone(), outer.clone());
        let (finished, running) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) = running.recv_timeout(SIGNAL_POLL) {
                if stopped.is_aborted() || caller.as_ref().is_some_and(AbortHandle::is_aborted) {
                    cancelled.abort();
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            let _finished = finished;
            if let Err(message) = service.forward(&model, &context, &options, &events) {
                let mut error = AssistantMessage::pending(&model, (service.0.options.now_ms)() as f64);
                error.stop_reason = StopReason::Error;
                error.error_message = Some(message);
                // Nobody may be listening any more.
                events.send(AssistantMessageEvent::Error { reason: StopReason::Error, error }).ok();
            }
        });
        EventStream::new(receiver, outer)
    }

    /// Sends the request and passes its events on until it ends or nobody listens.
    fn forward(
        &self,
        model: &Model,
        context: &Context,
        options: &CodexStreamOptions,
        events: &mpsc::Sender<AssistantMessageEvent>,
    ) -> Result<(), String> {
        let mut prepared = self.prepare_isolated_stream(model, options)?;
        let env = (self.0.options.env)();
        prepared.options.transport = Some(in_process_codex_transport(
            options.transport,
            CodexTransportHost {
                web_socket_available: (self.0.options.web_socket_available)(),
                base_url: Some(&prepared.model.base_url),
                env: prepared.options.request.env.as_ref(),
                app_env: &env,
            },
        ));
        let abort = prepared.options.request.abort.clone().unwrap_or_default();
        let mut source = (self.0.models.stream())(&prepared.model, context, &prepared.options)?;
        loop {
            if prepared.signal.is_aborted() {
                abort.abort();
            }
            let event = match source.next_event_timeout(SIGNAL_POLL) {
                Ok(Some(event)) => event,
                Ok(None) => return Ok(()),
                Err(_) => continue,
            };
            if let AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } =
                &event
            {
                prepared.observe_result(message, false);
            }
            if events.send(event).is_err() {
                abort.abort();
                return Ok(());
            }
        }
    }
}
