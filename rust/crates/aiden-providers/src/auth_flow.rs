//! `main/services/provider-auth-flow-core.ts`: one interactive provider sign-in at a time, owned by
//! the window that started it.
//!
//! A provider's login runs on its own thread and talks to the person only through
//! [`AuthInteraction`]: prompts, links and progress cross to the window as app-owned copy, and a
//! raw provider error never does. Saving the credential is the point of no return: a cancellation
//! wins before it, the finished save wins after it.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};

use crate::pi_remote_catalog::CancelToken;
use crate::provider_list::OPENAI_CODEX_PROVIDER_ID;
use crate::provider_login_identity::is_uuid_v4;

/// `providers:auth:prompt`.
pub const AUTH_PROMPT_CHANNEL: &str = "providers:auth:prompt";
/// `providers:auth:event`.
pub const AUTH_EVENT_CHANNEL: &str = "providers:auth:event";
/// `providers:auth:done`.
pub const AUTH_DONE_CHANNEL: &str = "providers:auth:done";
/// `providers:auth:error`.
pub const AUTH_ERROR_CHANNEL: &str = "providers:auth:error";

const MAX_RESPONSE_LENGTH: usize = 8_192;
const MAX_EXTERNAL_URL_LENGTH: usize = 8_192;
const DEFAULT_FLOW_TIMEOUT: Duration = Duration::from_secs(16 * 60);
const DEFAULT_AUTH_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a prompt looks at its own signal.
const PROMPT_SIGNAL_POLL: Duration = Duration::from_millis(5);
const SAFE_DIAGNOSTIC_CODES: [&str; 6] =
    ["ABORT_ERR", "EADDRINUSE", "ECONNREFUSED", "ECONNRESET", "ENETUNREACH", "ETIMEDOUT"];
const SAFE_ERROR_NAMES: [&str; 5] =
    ["AbortError", "Error", "ModelsError", "ProviderAuthCancellationError", "TypeError"];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `ProviderAuthRequestError`: why a request was refused, in words that are safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AuthRequestError(pub String);

fn refuse(message: &str) -> AuthRequestError {
    AuthRequestError(message.to_owned())
}

/// What a provider's login failed with. Only its name and code can reach a diagnostic, and only
/// known ones; the message is used to classify it and goes nowhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthFailure {
    /// `error.name`.
    pub name: String,
    /// `error.code`.
    pub code: Option<String>,
    /// `error.message`.
    pub message: String,
}

impl AuthFailure {
    /// A plain failure.
    pub fn new(message: impl Into<String>) -> Self {
        Self { name: "Error".to_owned(), code: None, message: message.into() }
    }
    /// A failure with a name of its own.
    pub fn named(name: &str, message: impl Into<String>) -> Self {
        Self { name: name.to_owned(), code: None, message: message.into() }
    }
    /// Adds `error.code`.
    pub fn with_code(mut self, code: &str) -> Self {
        self.code = Some(code.to_owned());
        self
    }
    /// The person cancelled the sign-in.
    pub fn cancelled() -> Self {
        Self::named("ProviderAuthCancellationError", "Provider authentication was cancelled.")
    }
    fn prompt_aborted() -> Self {
        Self::named("AbortError", "The provider authentication prompt is no longer active.")
    }
}

/// How the person signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthType {
    /// A browser or device-code sign-in.
    #[default]
    OAuth,
    /// The provider's own key fields.
    ApiKey,
}

/// `ProviderAuthStartRequest`; also names the flow to cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthStartRequest {
    /// The window's id for this attempt.
    pub flow_id: String,
    /// The provider.
    pub provider_id: String,
    /// How to sign in.
    pub auth_type: AuthType,
}

/// `ProviderAuthResponseRequest`. Its `Debug` never prints the answer.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthResponseRequest {
    /// The flow it answers.
    pub flow_id: String,
    /// The provider.
    pub provider_id: String,
    /// The prompt it answers.
    pub prompt_id: String,
    /// What the person entered, or the chosen option's id.
    pub value: String,
}

impl std::fmt::Debug for AuthResponseRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthResponseRequest")
            .field("flow_id", &self.flow_id)
            .field("provider_id", &self.provider_id)
            .field("prompt_id", &self.prompt_id)
            .finish_non_exhaustive()
    }
}

/// One choice of a select prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthOption {
    /// The provider's id for it.
    pub id: String,
    /// Its label.
    pub label: String,
    /// More about it.
    pub description: Option<String>,
}

/// What a login asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthPromptKind {
    /// Plain text.
    Text,
    /// A secret.
    Secret,
    /// An authorization code or redirect URL.
    ManualCode,
    /// One of these.
    Select(Vec<AuthOption>),
}

/// `AuthPrompt`.
#[derive(Debug, Clone)]
pub struct AuthPrompt {
    /// What it asks for.
    pub kind: AuthPromptKind,
    /// The provider's question.
    pub message: String,
    /// The provider's example.
    pub placeholder: Option<String>,
    /// Withdraws only this prompt.
    pub signal: Option<CancelToken>,
}

impl AuthPrompt {
    /// A prompt without an example or a signal of its own.
    pub fn new(kind: AuthPromptKind, message: &str) -> Self {
        Self { kind, message: message.to_owned(), placeholder: None, signal: None }
    }
    /// Adds the provider's example.
    pub fn with_placeholder(mut self, placeholder: &str) -> Self {
        self.placeholder = Some(placeholder.to_owned());
        self
    }
    fn type_name(&self) -> &'static str {
        match self.kind {
            AuthPromptKind::Text => "text",
            AuthPromptKind::Secret => "secret",
            AuthPromptKind::ManualCode => "manual_code",
            AuthPromptKind::Select(_) => "select",
        }
    }
}

/// A link an information event carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthLink {
    /// Where it goes.
    pub url: String,
    /// Its label.
    pub label: Option<String>,
}

/// `AuthEvent`.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthEvent {
    /// Sign in on this page.
    AuthUrl {
        /// The page.
        url: String,
        /// What to do there.
        instructions: Option<String>,
    },
    /// Enter this code on that page.
    DeviceCode {
        /// The code.
        user_code: String,
        /// The page.
        verification_uri: String,
        /// Seconds between checks.
        interval_seconds: Option<f64>,
        /// Seconds the code lasts.
        expires_in_seconds: Option<f64>,
    },
    /// Something to know.
    Info {
        /// The text.
        message: String,
        /// Pages about it.
        links: Vec<AuthLink>,
    },
    /// Work under way.
    Progress {
        /// The text.
        message: String,
    },
}

/// Where a provider's login reaches the person: the app's window through [`AuthFlowCoordinator`],
/// or the terminal of `aiden auth login`.
pub trait AuthHost: Send + Sync {
    /// Aborts with the whole sign-in.
    fn signal(&self) -> CancelToken;
    /// Asks the person, and waits for the answer.
    ///
    /// # Errors
    /// When the sign-in or this prompt is cancelled, or the prompt cannot be shown.
    fn prompt(&self, prompt: &AuthPrompt) -> Result<String, AuthFailure>;
    /// Tells the person something.
    ///
    /// # Errors
    /// When the provider supplied a link or code that must not be used.
    fn notify(&self, event: AuthEvent) -> Result<(), AuthFailure>;
}

/// What a provider's login can use to reach the person (`AuthInteraction`).
#[derive(Clone)]
pub struct AuthInteraction(Arc<dyn AuthHost>);

impl std::fmt::Debug for AuthInteraction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthInteraction").finish_non_exhaustive()
    }
}

impl AuthInteraction {
    /// Reaches the person through `host`.
    pub fn new(host: Arc<dyn AuthHost>) -> Self {
        Self(host)
    }
    /// Aborts with the whole flow.
    pub fn signal(&self) -> CancelToken {
        self.0.signal()
    }
    /// Asks the person, and waits for the answer.
    ///
    /// # Errors
    /// When the flow or this prompt is cancelled, or the prompt cannot be shown.
    pub fn prompt(&self, prompt: AuthPrompt) -> Result<String, AuthFailure> {
        self.0.prompt(&prompt)
    }
    /// Tells the person something. Ignored once the flow has ended.
    ///
    /// # Errors
    /// When the provider supplied a link or code that must not be used.
    pub fn notify(&self, event: AuthEvent) -> Result<(), AuthFailure> {
        self.0.notify(event)
    }
}

/// The window's own sign-in.
struct FlowHost {
    flow: Arc<Flow>,
    session: Arc<Session>,
}

impl AuthHost for FlowHost {
    fn signal(&self) -> CancelToken {
        self.session.cancel.clone()
    }
    fn prompt(&self, prompt: &AuthPrompt) -> Result<String, AuthFailure> {
        self.flow.request_prompt(&self.session, prompt)
    }
    fn notify(&self, event: AuthEvent) -> Result<(), AuthFailure> {
        self.flow.notify(&self.session, event)
    }
}

/// `ProviderLogoutBackend`.
pub trait LogoutBackend: Send + Sync {
    /// The provider's status.
    ///
    /// # Errors
    /// When it cannot be read.
    fn snapshot(&self) -> Result<Value, AuthFailure>;
    /// Removes the stored credential.
    ///
    /// # Errors
    /// When it was not removed.
    fn logout(&self) -> Result<(), AuthFailure>;
    /// The status to report when the credential is gone but the status cannot be read.
    fn committed_fallback(&self) -> Option<Value> {
        None
    }
}

/// `ProviderAuthBackend`.
pub trait AuthBackend: LogoutBackend {
    /// Signs in without storing anything.
    ///
    /// # Errors
    /// When the sign-in did not complete.
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure>;
    /// Stores the credential; `Some` is a warning about something less than the sign-in.
    ///
    /// # Errors
    /// When it was not stored.
    fn commit_credential(&self, credential: Value) -> Result<Option<String>, AuthFailure>;
    /// What follows a stored credential, such as reading the account's models; `Some` is a warning.
    /// It ends early when `signal` aborts: the app is quitting, and does not wait for it.
    fn after_commit(&self, signal: &CancelToken) -> Option<String> {
        let _ = signal;
        None
    }
}

/// Removes an invalidation listener.
pub type RemoveListener = Box<dyn FnOnce() + Send>;

/// `ProviderAuthOwner`: the window, and the view in it, that a flow belongs to.
pub trait AuthOwner: Send + Sync {
    /// The window.
    fn id(&self) -> i64;
    /// The view in it: a window that was rebuilt is another owner.
    fn document_id(&self) -> String;
    /// The window is gone.
    fn is_destroyed(&self) -> bool;
    /// Delivers one notification.
    ///
    /// # Errors
    /// When the window can no longer receive it.
    fn send(&self, channel: &str, payload: Value) -> Result<(), String>;
    /// Runs `listener` once the owner is gone.
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> RemoveListener;
}

/// `ProviderAuthDiagnostic`: what may be logged about a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthDiagnostic {
    /// `login`, `logout` or `open_external`.
    pub operation: &'static str,
    /// The provider.
    pub provider_id: String,
    /// A known error name, or `UnknownError`.
    pub error_name: String,
    /// A known error code.
    pub error_code: Option<String>,
}

type BackendFor = dyn Fn(&str, AuthType) -> Result<Arc<dyn AuthBackend>, AuthFailure> + Send + Sync;
type LogoutBackendFor = dyn Fn(&str) -> Result<Arc<dyn LogoutBackend>, AuthFailure> + Send + Sync;

/// Opens a checked page in the person's browser.
pub type OpenExternal = dyn Fn(&str) -> Result<(), AuthFailure> + Send + Sync;

/// Hears of a stored sign-in.
pub type Connected = dyn Fn(&str, AuthType) + Send + Sync;

/// `ProviderAuthFlowDependencies`.
#[derive(Clone)]
pub struct AuthFlowDependencies {
    /// The provider's sign-in.
    pub backend_for: Arc<BackendFor>,
    /// The provider's sign-out, when it is not its sign-in's.
    pub logout_backend_for: Option<Arc<LogoutBackendFor>>,
    /// Opens a checked page in the person's browser.
    pub open_external: Arc<OpenExternal>,
    /// Receives what may be logged.
    pub diagnostic: Arc<dyn Fn(AuthDiagnostic) + Send + Sync>,
    /// Told once per stored sign-in (`provider_connected`).
    pub connected: Arc<Connected>,
    /// How long a whole sign-in may take.
    pub flow_timeout: Duration,
    /// How long a cancelled login may take to clean up before the next may start.
    pub auth_cleanup_timeout: Duration,
    /// Names prompts.
    pub create_id: Arc<dyn Fn() -> String + Send + Sync>,
}

impl std::fmt::Debug for AuthFlowDependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthFlowDependencies").field("flow_timeout", &self.flow_timeout).finish_non_exhaustive()
    }
}

impl AuthFlowDependencies {
    /// The defaults around a backend and a browser.
    pub fn new(
        backend_for: impl Fn(&str, AuthType) -> Result<Arc<dyn AuthBackend>, AuthFailure> + Send + Sync + 'static,
        open_external: impl Fn(&str) -> Result<(), AuthFailure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            backend_for: Arc::new(backend_for),
            logout_backend_for: None,
            open_external: Arc::new(open_external),
            diagnostic: Arc::new(|_| {}),
            connected: Arc::new(|_, _| {}),
            flow_timeout: DEFAULT_FLOW_TIMEOUT,
            auth_cleanup_timeout: DEFAULT_AUTH_CLEANUP_TIMEOUT,
            create_id: Arc::new(|| RandomIds.uuid()),
        }
    }
}

struct PendingPrompt {
    id: String,
    select_values: Option<HashMap<String, String>>,
    reply: Sender<Result<String, AuthFailure>>,
}

#[derive(Default)]
struct SessionState {
    committing: bool,
    timed_out: bool,
    suppressed: bool,
    pending: Option<PendingPrompt>,
    remove_invalidation: Option<RemoveListener>,
}

/// What wakes a session's own thread.
enum Wake {
    Settled(Result<Value, AuthFailure>),
    Aborted,
}

struct Session {
    flow_id: String,
    provider_id: String,
    auth_type: AuthType,
    backend: Arc<dyn AuthBackend>,
    owner: Arc<dyn AuthOwner>,
    cancel: CancelToken,
    /// Ends what follows the stored credential.
    follow_up: CancelToken,
    wake: Mutex<Sender<Wake>>,
    state: Mutex<SessionState>,
}

impl Session {
    fn codex(&self) -> bool {
        self.provider_id == OPENAI_CODEX_PROVIDER_ID
    }

    /// Cancels the login, unless its credential is already being stored.
    fn abort(&self) {
        let pending = {
            let mut state = lock(&self.state);
            if state.committing || self.cancel.is_aborted() {
                return;
            }
            self.cancel.abort();
            state.pending.take()
        };
        if let Some(pending) = pending {
            drop(pending.reply.send(Err(AuthFailure::cancelled())));
        }
        drop(lock(&self.wake).send(Wake::Aborted));
    }

    fn payload(&self) -> Object {
        let mut payload = Object::new();
        payload.insert("flowId", Value::from(self.flow_id.as_str()));
        payload.insert("providerId", Value::from(self.provider_id.as_str()));
        payload
    }

    /// Delivers to the owner; a window that cannot receive ends the flow.
    fn send(&self, channel: &str, payload: Object) -> bool {
        if lock(&self.state).suppressed || self.owner.is_destroyed() {
            return false;
        }
        if self.owner.send(channel, Value::Object(payload)).is_ok() {
            return true;
        }
        lock(&self.state).suppressed = true;
        self.abort();
        false
    }

    fn send_done(&self, cancelled: bool, warning: Option<&str>) {
        let mut done = self.payload();
        done.insert("cancelled", Value::Bool(cancelled));
        if let Some(warning) = warning.filter(|warning| !warning.is_empty()) {
            done.insert("warning", Value::from(bounded(Some(warning), "Provider catalog refresh failed.", 512)));
        }
        self.send(AUTH_DONE_CHANNEL, done);
    }

    fn send_error(&self, failure: &AuthFailure) {
        let timed_out = lock(&self.state).timed_out;
        let (code, message) = classify(failure, timed_out, self.codex());
        let mut error = self.payload();
        error.insert("code", Value::from(code));
        error.insert("message", Value::from(message));
        self.send(AUTH_ERROR_CHANNEL, error);
    }

    /// The terminal event of a login that was stopped before its credential was stored.
    fn send_stopped(&self) {
        if lock(&self.state).timed_out {
            self.send_error(&AuthFailure::cancelled());
        } else {
            self.send_done(true, None);
        }
    }
}

#[derive(Default)]
struct FlowState {
    active: Option<Arc<Session>>,
    /// The active sign-in's credential is stored.
    saved: bool,
    logging_out: bool,
    disposed: bool,
}

struct Flow {
    dependencies: AuthFlowDependencies,
    state: Mutex<FlowState>,
    settled: Condvar,
}

/// `ProviderAuthFlowCoordinator`.
#[derive(Clone)]
pub struct AuthFlowCoordinator(Arc<Flow>);

impl std::fmt::Debug for AuthFlowCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthFlowCoordinator").finish_non_exhaustive()
    }
}

/// `cancel`'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// The login was cancelled.
    Cancelled,
    /// Its credential is being stored; the terminal event will say how that went.
    Finishing,
}

impl AuthFlowCoordinator {
    /// A coordinator without a sign-in.
    pub fn new(dependencies: AuthFlowDependencies) -> Self {
        Self(Arc::new(Flow { dependencies, state: Mutex::default(), settled: Condvar::new() }))
    }

    /// A provider's status.
    ///
    /// # Errors
    /// When the provider is unknown, its status cannot be read, or the app is closing.
    pub fn status(&self, provider_id: &str) -> Result<Value, AuthRequestError> {
        let provider_id = parse_provider_id(Some(provider_id))?;
        self.0.assert_available()?;
        let read = (self.0.dependencies.backend_for)(&provider_id, AuthType::OAuth).and_then(|b| b.snapshot());
        read.map_err(|failure| AuthRequestError(failure.message))
    }

    /// Starts a sign-in for `owner`; prompts and the result arrive as notifications.
    ///
    /// # Errors
    /// When the request or window is not valid, or another sign-in or a sign-out is under way.
    pub fn start(&self, owner: Arc<dyn AuthOwner>, request: &AuthStartRequest) -> Result<(), AuthRequestError> {
        let flow = &self.0;
        flow.assert_available()?;
        assert_usable(owner.as_ref())?;
        let flow_id = parse_flow_id(Some(&request.flow_id))?;
        let provider_id = parse_provider_id(Some(&request.provider_id))?;
        let backend = (flow.dependencies.backend_for)(&provider_id, request.auth_type)
            .map_err(|failure| AuthRequestError(failure.message))?;
        let codex = provider_id == OPENAI_CODEX_PROVIDER_ID;
        let (wake, woken) = channel();
        let session = Arc::new(Session {
            flow_id,
            provider_id,
            auth_type: request.auth_type,
            backend,
            owner,
            cancel: CancelToken::new(),
            follow_up: CancelToken::new(),
            wake: Mutex::new(wake),
            state: Mutex::default(),
        });
        {
            let mut state = lock(&flow.state);
            if state.disposed {
                return Err(refuse("Provider authentication is shutting down."));
            }
            if state.logging_out {
                return Err(refuse(if codex {
                    "ChatGPT sign-out is still in progress."
                } else {
                    "Provider sign-out is still in progress."
                }));
            }
            if let Some(active) = &state.active {
                return Err(refuse(if active.flow_id == session.flow_id {
                    "This provider authentication flow is already active."
                } else if codex {
                    "Another ChatGPT sign-in is already in progress."
                } else {
                    "Another provider sign-in is already in progress."
                }));
            }
            state.active = Some(Arc::clone(&session));
            state.saved = false;
        }
        let invalidated = Arc::downgrade(&session);
        let remove = session.owner.on_invalidated(Box::new(move || {
            if let Some(session) = invalidated.upgrade() {
                lock(&session.state).suppressed = true;
                session.abort();
            }
        }));
        lock(&session.state).remove_invalidation = Some(remove);
        let running = Arc::clone(flow);
        std::thread::spawn(move || running.run(&session, &woken));
        Ok(())
    }

    /// Answers the flow's current prompt.
    ///
    /// # Errors
    /// When the flow is not this window's, the prompt is gone, or the answer is not allowed.
    pub fn respond(&self, owner: &dyn AuthOwner, request: &AuthResponseRequest) -> Result<(), AuthRequestError> {
        self.0.assert_available()?;
        let session = self.0.owned_session(owner, &request.flow_id, &request.provider_id)?;
        parse_prompt_id(Some(&request.prompt_id))?;
        if utf16_len(&request.value) > MAX_RESPONSE_LENGTH {
            return Err(refuse("Provider authentication response is invalid."));
        }
        let mut state = lock(&session.state);
        let Some(pending) = state.pending.as_ref().filter(|pending| pending.id == request.prompt_id) else {
            return Err(refuse("This provider authentication prompt is no longer active."));
        };
        let value = match &pending.select_values {
            None => request.value.clone(),
            Some(values) => values
                .get(&request.value)
                .cloned()
                .ok_or_else(|| refuse("Select one of the available sign-in options."))?,
        };
        if let Some(pending) = state.pending.take() {
            drop(pending.reply.send(Ok(value)));
        }
        Ok(())
    }

    /// Cancels the window's own flow.
    ///
    /// # Errors
    /// When the flow is not this window's.
    pub fn cancel(&self, owner: &dyn AuthOwner, request: &AuthStartRequest) -> Result<CancelOutcome, AuthRequestError> {
        self.0.assert_available()?;
        let session = self.0.owned_session(owner, &request.flow_id, &request.provider_id)?;
        if lock(&session.state).committing {
            return Ok(CancelOutcome::Finishing);
        }
        session.abort();
        // The credential may have begun to be stored between the two.
        Ok(if session.cancel.is_aborted() { CancelOutcome::Cancelled } else { CancelOutcome::Finishing })
    }

    /// Signs out of a provider and returns its status afterwards.
    ///
    /// # Errors
    /// When a sign-in or sign-out is under way, or the credential was not removed. The message
    /// never carries the provider's own.
    pub fn logout(&self, provider_id: &str) -> Result<Value, AuthRequestError> {
        let dependencies = &self.0.dependencies;
        self.logout_through(provider_id, |id| match &dependencies.logout_backend_for {
            Some(logout_backend_for) => logout_backend_for(id),
            None => (dependencies.backend_for)(id, AuthType::OAuth).map(|backend| backend as Arc<dyn LogoutBackend>),
        })
    }

    /// [`Self::logout`] of a provider whose sign-out the caller brings. It takes the same turn as
    /// every other sign-in and sign-out, and [`Self::shutdown`] waits for it.
    ///
    /// # Errors
    /// As [`Self::logout`].
    pub fn logout_through(
        &self,
        provider_id: &str,
        backend_for: impl FnOnce(&str) -> Result<Arc<dyn LogoutBackend>, AuthFailure>,
    ) -> Result<Value, AuthRequestError> {
        let flow = &self.0;
        let provider_id = parse_provider_id(Some(provider_id))?;
        {
            let mut state = lock(&flow.state);
            if state.disposed {
                return Err(refuse("Provider authentication is shutting down."));
            }
            if state.active.is_some() {
                return Err(refuse("Finish or cancel the active provider sign-in before signing out."));
            }
            if state.logging_out {
                return Err(refuse("Provider sign-out is already in progress."));
            }
            state.logging_out = true;
        }
        let _finished = LogoutFinished(flow);
        let signed_out = backend_for(&provider_id).and_then(|backend| backend.logout().map(|()| backend));
        let backend = signed_out.map_err(|failure| {
            flow.report("logout", &provider_id, &failure);
            refuse("Provider sign-out did not complete. Try again.")
        })?;
        match backend.snapshot() {
            Ok(snapshot) => Ok(snapshot),
            Err(failure) => backend.committed_fallback().ok_or(AuthRequestError(failure.message)),
        }
    }

    /// Cancels the sign-in silently and refuses new ones; waits for a save, a cancelled login's
    /// cleanup or a sign-out that is still running, but not for what follows a save.
    pub fn shutdown(&self) {
        let flow = &self.0;
        let active = {
            let mut state = lock(&flow.state);
            state.disposed = true;
            state.active.clone()
        };
        if let Some(session) = active {
            lock(&session.state).suppressed = true;
            session.follow_up.abort();
            session.abort();
        }
        let mut state = lock(&flow.state);
        while state.active.is_some() && !state.saved || state.logging_out {
            state = flow.settled.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct LogoutFinished<'a>(&'a Flow);

impl Drop for LogoutFinished<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).logging_out = false;
        self.0.settled.notify_all();
    }
}

/// Frees the sign-in slot when a session's thread ends, however it ends.
struct SessionFinished<'a>(&'a Flow, &'a Arc<Session>);

impl Drop for SessionFinished<'_> {
    fn drop(&mut self) {
        let (remove, pending) = {
            let mut state = lock(&self.1.state);
            (state.remove_invalidation.take(), state.pending.take())
        };
        if let Some(pending) = pending {
            drop(pending.reply.send(Err(AuthFailure::cancelled())));
        }
        if let Some(remove) = remove {
            remove();
        }
        let mut state = lock(&self.0.state);
        if state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, self.1)) {
            state.active = None;
        }
        drop(state);
        self.0.settled.notify_all();
    }
}

impl Flow {
    fn run(self: &Arc<Self>, session: &Arc<Session>, woken: &Receiver<Wake>) {
        let finished = SessionFinished(self, session);
        let interaction =
            AuthInteraction::new(Arc::new(FlowHost { flow: Arc::clone(self), session: Arc::clone(session) }));
        let backend = Arc::clone(&session.backend);
        let settle = lock(&session.wake).clone();
        std::thread::spawn(move || {
            let login = std::panic::AssertUnwindSafe(|| backend.authenticate(&interaction));
            let outcome = std::panic::catch_unwind(login)
                .unwrap_or_else(|_| Err(AuthFailure::new("Provider authentication ended unexpectedly.")));
            drop(settle.send(Wake::Settled(outcome)));
        });

        let outcome = match woken.recv_timeout(self.dependencies.flow_timeout) {
            Ok(Wake::Settled(outcome)) => Some(outcome),
            Ok(Wake::Aborted) | Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                lock(&session.state).timed_out = true;
                session.abort();
                None
            }
        };
        let Some(outcome) = outcome else {
            // The terminal event says the slot can be used again, so the login gets a bounded
            // chance to clean up first.
            // A session aborts once, so this skips at most one wake before the bounded wait.
            while let Ok(Wake::Aborted) = woken.recv_timeout(self.dependencies.auth_cleanup_timeout) {}
            session.send_stopped();
            return;
        };
        // Cancellation wins before this; from here on the save does.
        let committing = {
            let mut state = lock(&session.state);
            state.committing = outcome.is_ok() && !session.cancel.is_aborted();
            state.committing
        };
        let stored = match outcome {
            Ok(credential) if committing => session.backend.commit_credential(credential).map(|warning| {
                lock(&self.state).saved = true;
                self.settled.notify_all();
                warning.or_else(|| session.backend.after_commit(&session.follow_up))
            }),
            Ok(_) => {
                session.send_stopped();
                return;
            }
            Err(failure) => Err(failure),
        };
        match stored {
            Ok(warning) => {
                (self.dependencies.connected)(&session.provider_id, session.auth_type);
                session.send_done(false, warning.as_deref());
            }
            Err(_) if session.cancel.is_aborted() && !lock(&session.state).timed_out => session.send_done(true, None),
            Err(failure) => {
                self.report("login", &session.provider_id, &failure);
                session.send_error(&failure);
            }
        }
        drop(finished);
    }

    fn is_current(&self, session: &Arc<Session>) -> bool {
        !session.cancel.is_aborted()
            && lock(&self.state).active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session))
    }

    fn request_prompt(&self, session: &Arc<Session>, prompt: &AuthPrompt) -> Result<String, AuthFailure> {
        if !self.is_current(session) {
            return Err(AuthFailure::cancelled());
        }
        if prompt.signal.as_ref().is_some_and(CancelToken::is_aborted) {
            return Err(AuthFailure::prompt_aborted());
        }
        let prompt_id = (self.dependencies.create_id)();
        if !is_uuid_v4(&prompt_id) {
            return Err(AuthFailure::new("Provider authentication generated an invalid prompt ID."));
        }
        let (payload, select_values) = prepare_prompt(session, &prompt_id, prompt)?;
        let (reply, answered) = channel();
        {
            let mut state = lock(&session.state);
            if state.pending.is_some() {
                return Err(AuthFailure::new("Provider authentication requested overlapping prompts."));
            }
            if session.cancel.is_aborted() {
                return Err(AuthFailure::cancelled());
            }
            state.pending = Some(PendingPrompt { id: prompt_id.clone(), select_values, reply });
        }
        if !session.send(AUTH_PROMPT_CHANNEL, payload) {
            session.abort();
        }
        let Some(signal) = &prompt.signal else {
            return answered.recv().unwrap_or_else(|_| Err(AuthFailure::cancelled()));
        };
        loop {
            match answered.recv_timeout(PROMPT_SIGNAL_POLL) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Disconnected) => return Err(AuthFailure::cancelled()),
                Err(RecvTimeoutError::Timeout) if signal.is_aborted() => {
                    let mut state = lock(&session.state);
                    if state.pending.as_ref().is_some_and(|pending| pending.id == prompt_id) {
                        state.pending = None;
                        return Err(AuthFailure::prompt_aborted());
                    }
                    // Answered or cancelled just before: that answer is in the channel.
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn notify(&self, session: &Arc<Session>, event: AuthEvent) -> Result<(), AuthFailure> {
        // A login may still be unwinding after it was cancelled. Ignoring its late notification
        // lets its next prompt fail and reach its own cleanup.
        if !self.is_current(session) {
            return Ok(());
        }
        let codex = session.codex();
        let mut payload = session.payload();
        let mut page = None;
        match event {
            AuthEvent::AuthUrl { url, instructions } => {
                let url = external_https_url(&url, codex)?;
                let instructions = if codex {
                    "Complete sign-in in your browser.".to_owned()
                } else {
                    bounded(instructions.as_deref(), "Complete setup in your browser.", 2_048)
                };
                payload.insert("type", Value::from("auth_url"));
                payload.insert("url", Value::from(url.as_str()));
                payload.insert("instructions", Value::from(instructions));
                page = Some(url);
            }
            AuthEvent::DeviceCode { user_code, verification_uri, interval_seconds, expires_in_seconds } => {
                let url = external_https_url(&verification_uri, codex)?;
                if user_code.is_empty() || utf16_len(&user_code) > 256 {
                    return Err(AuthFailure::new("Provider authentication supplied an invalid device code."));
                }
                payload.insert("type", Value::from("device_code"));
                payload.insert("userCode", Value::from(user_code));
                payload.insert("verificationUri", Value::from(url.as_str()));
                for (name, seconds) in [("intervalSeconds", interval_seconds), ("expiresInSeconds", expires_in_seconds)]
                {
                    if let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0) {
                        payload.insert(name, Value::from(seconds));
                    }
                }
                page = Some(url);
            }
            AuthEvent::Info { message, links } => {
                payload.insert("type", Value::from("info"));
                let message = if codex {
                    "OpenAI provided an update during sign-in.".to_owned()
                } else {
                    bounded(Some(&message), "Provider setup is in progress.", 2_048)
                };
                payload.insert("message", Value::from(message));
                // ChatGPT's text stays here. Another provider's help pages are shown, never with a
                // query or fragment that could carry a credential.
                if !codex && !links.is_empty() {
                    let links = links.iter().take(8).map(instructional_link).collect::<Result<Vec<_>, _>>()?;
                    payload.insert("links", Value::Array(links));
                }
            }
            AuthEvent::Progress { message } => {
                payload.insert("type", Value::from("progress"));
                let message = if codex {
                    "Signing in to ChatGPT…".to_owned()
                } else {
                    bounded(Some(&message), "Completing provider setup…", 2_048)
                };
                payload.insert("message", Value::from(message));
            }
        }
        let opened = page.as_deref().map(|url| (self.dependencies.open_external)(url));
        if !session.send(AUTH_EVENT_CHANNEL, payload) {
            session.abort();
        }
        if let (Some(url), Some(Err(failure))) = (page, opened) {
            self.report("open_external", &session.provider_id, &failure);
            if self.is_current(session) {
                let mut failed = session.payload();
                failed.insert("type", Value::from("browser_open_failed"));
                failed.insert("url", Value::from(url));
                failed.insert(
                    "message",
                    Value::from("Aiden couldn't open the browser automatically. Use the sign-in link below."),
                );
                session.send(AUTH_EVENT_CHANNEL, failed);
            }
        }
        Ok(())
    }

    fn owned_session(
        &self,
        owner: &dyn AuthOwner,
        flow_id: &str,
        provider_id: &str,
    ) -> Result<Arc<Session>, AuthRequestError> {
        assert_usable(owner)?;
        let flow_id = parse_flow_id(Some(flow_id))?;
        let provider_id = parse_provider_id(Some(provider_id))?;
        lock(&self.state)
            .active
            .as_ref()
            .filter(|session| {
                session.flow_id == flow_id
                    && session.provider_id == provider_id
                    && session.owner.id() == owner.id()
                    && session.owner.document_id() == owner.document_id()
            })
            .cloned()
            .ok_or_else(|| refuse("Provider authentication flow is not owned by this window."))
    }

    fn assert_available(&self) -> Result<(), AuthRequestError> {
        if lock(&self.state).disposed {
            return Err(refuse("Provider authentication is shutting down."));
        }
        Ok(())
    }

    fn report(&self, operation: &'static str, provider_id: &str, failure: &AuthFailure) {
        let known_name = SAFE_ERROR_NAMES.contains(&failure.name.as_str());
        (self.dependencies.diagnostic)(AuthDiagnostic {
            operation,
            provider_id: provider_id.to_owned(),
            error_name: if known_name { failure.name.clone() } else { "UnknownError".to_owned() },
            error_code: failure.code.clone().filter(|code| SAFE_DIAGNOSTIC_CODES.contains(&code.as_str())),
        });
    }
}

fn assert_usable(owner: &dyn AuthOwner) -> Result<(), AuthRequestError> {
    if owner.id() <= 0 || owner.document_id().is_empty() || owner.is_destroyed() {
        return Err(refuse("Provider authentication window is unavailable."));
    }
    Ok(())
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `boundedCopy`: trimmed and cut to `max` UTF-16 units, or the fallback.
fn bounded(value: Option<&str>, fallback: &str, max: usize) -> String {
    let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) else { return fallback.to_owned() };
    let mut units = 0;
    text.chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= max
        })
        .collect()
}

fn parse_provider_id(value: Option<&str>) -> Result<String, AuthRequestError> {
    let valid = |id: &&str| {
        (1..=128).contains(&id.len())
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    };
    value.filter(valid).map(str::to_owned).ok_or_else(|| refuse("Provider authentication provider ID is invalid."))
}

fn parse_flow_id(value: Option<&str>) -> Result<String, AuthRequestError> {
    value
        .filter(|id| is_uuid_v4(id))
        .map(str::to_owned)
        .ok_or_else(|| refuse("Provider authentication flow ID is invalid."))
}

fn parse_prompt_id(value: Option<&str>) -> Result<String, AuthRequestError> {
    value
        .filter(|id| is_uuid_v4(id))
        .map(str::to_owned)
        .ok_or_else(|| refuse("Provider authentication prompt ID is invalid."))
}

fn assert_keys(request: &Object, allowed: &[&str]) -> Result<(), AuthRequestError> {
    if request.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(refuse("Provider authentication request has an invalid shape."));
    }
    Ok(())
}

/// `parseProviderAuthStartRequest`.
///
/// # Errors
/// When a field is missing, malformed or unknown.
pub fn parse_auth_start_request(value: &Value) -> Result<AuthStartRequest, AuthRequestError> {
    let request = value.as_object().ok_or_else(|| refuse("Provider authentication request is invalid."))?;
    assert_keys(request, &["flowId", "providerId", "authType"])?;
    Ok(AuthStartRequest {
        flow_id: parse_flow_id(request.get("flowId").and_then(Value::as_str))?,
        provider_id: parse_provider_id(request.get("providerId").and_then(Value::as_str))?,
        auth_type: match request.get("authType").map(Value::as_str) {
            None | Some(Some("oauth")) => AuthType::OAuth,
            Some(Some("api_key")) => AuthType::ApiKey,
            Some(_) => return Err(refuse("Provider authentication method is invalid.")),
        },
    })
}

/// `parseProviderAuthResponseRequest`.
///
/// # Errors
/// When a field is missing, malformed, too long or unknown.
pub fn parse_auth_response_request(value: &Value) -> Result<AuthResponseRequest, AuthRequestError> {
    let invalid = || refuse("Provider authentication response is invalid.");
    let request = value.as_object().ok_or_else(invalid)?;
    assert_keys(request, &["flowId", "providerId", "promptId", "value"])?;
    let answer = request.get("value").and_then(Value::as_str);
    let answer = answer.filter(|answer| utf16_len(answer) <= MAX_RESPONSE_LENGTH).ok_or_else(invalid)?;
    Ok(AuthResponseRequest {
        flow_id: parse_flow_id(request.get("flowId").and_then(Value::as_str))?,
        provider_id: parse_provider_id(request.get("providerId").and_then(Value::as_str))?,
        prompt_id: parse_prompt_id(request.get("promptId").and_then(Value::as_str))?,
        value: answer.to_owned(),
    })
}

/// `externalHttpsUrl`: an https page without credentials, on OpenAI's own host for ChatGPT.
fn external_https_url(value: &str, codex: bool) -> Result<String, AuthFailure> {
    let invalid = || AuthFailure::new("Provider authentication supplied an invalid external URL.");
    if value.is_empty() || utf16_len(value) > MAX_EXTERNAL_URL_LENGTH {
        return Err(invalid());
    }
    let url = url::Url::parse(value).map_err(|_| AuthFailure::named("TypeError", "Invalid URL"))?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || host.is_empty() {
        return Err(invalid());
    }
    if codex && host != "auth.openai.com" {
        return Err(AuthFailure::new("ChatGPT authentication supplied an unexpected external host."));
    }
    Ok(url.to_string())
}

fn instructional_link(link: &AuthLink) -> Result<Value, AuthFailure> {
    let checked = external_https_url(&link.url, false)?;
    let mut url = url::Url::parse(&checked).map_err(|_| AuthFailure::named("TypeError", "Invalid URL"))?;
    url.set_query(None);
    url.set_fragment(None);
    let mut shown = Object::new();
    shown.insert("url", Value::from(url.to_string()));
    let label = bounded(link.label.as_deref(), "", 256);
    if !label.is_empty() {
        shown.insert("label", Value::from(label));
    }
    Ok(Value::Object(shown))
}

/// `classifyLoginError`: a code and sentence of the app's own.
fn classify(failure: &AuthFailure, timed_out: bool, codex: bool) -> (&'static str, &'static str) {
    let copy = |code: &'static str, chatgpt: &'static str, provider: &'static str| {
        (code, if codex { chatgpt } else { provider })
    };
    if timed_out {
        return copy(
            "timed_out",
            "ChatGPT sign-in timed out. Start a new sign-in attempt to try again.",
            "Provider setup timed out. Start a new setup attempt to try again.",
        );
    }
    let text =
        format!("{} {} {}", failure.name, failure.code.as_deref().unwrap_or_default(), failure.message).to_lowercase();
    let mentions = |any: &[&str]| any.iter().any(|part| text.contains(part));
    if mentions(&["eaddrinuse"]) || (mentions(&["1455"]) && mentions(&["listen"])) {
        return copy(
            "port_busy",
            "The local sign-in port is busy. Try again and choose Device code instead.",
            "The local setup port is busy. Try the provider's alternate setup method.",
        );
    }
    if mentions(&["429", "rate limit", "too many request"]) {
        return copy(
            "rate_limited",
            "OpenAI is temporarily limiting sign-in attempts. Wait a moment, then try again.",
            "The provider is temporarily limiting setup attempts. Wait a moment, then try again.",
        );
    }
    if mentions(&["timed out", "timeout", "expired_token", "device code expired"]) {
        return copy(
            "timed_out",
            "ChatGPT sign-in expired. Start a new sign-in attempt to try again.",
            "Provider setup expired. Start a new setup attempt to try again.",
        );
    }
    if mentions(&["state mismatch", "verification"]) {
        return copy(
            "verification_failed",
            "OpenAI could not verify this sign-in response. Start a new sign-in attempt.",
            "The provider could not verify this setup response. Start a new attempt.",
        );
    }
    copy(
        "sign_in_failed",
        "ChatGPT sign-in did not complete. Try again or use Device code.",
        "Provider setup did not complete. Check the requested information and try again.",
    )
}

type PreparedPrompt = (Object, Option<HashMap<String, String>>);

/// `preparePrompt`: ChatGPT's prompts in Aiden's own words, another provider's in its own. A
/// choice crosses as `option-N`, never as the provider's id.
fn prepare_prompt(session: &Session, prompt_id: &str, prompt: &AuthPrompt) -> Result<PreparedPrompt, AuthFailure> {
    let codex = session.codex();
    let (message, example) = match prompt.kind {
        AuthPromptKind::Select(_) => ("Choose how to sign in to ChatGPT.", None),
        AuthPromptKind::ManualCode => (
            "Paste the authorization code or redirect URL from your browser.",
            Some("Authorization code or redirect URL"),
        ),
        AuthPromptKind::Secret => ("Enter the requested sign-in secret.", None),
        AuthPromptKind::Text => ("Enter the requested sign-in information.", None),
    };
    let mut payload = session.payload();
    payload.insert("promptId", Value::from(prompt_id));
    payload.insert("type", Value::from(prompt.type_name()));
    let shown = if codex { message.to_owned() } else { bounded(Some(&prompt.message), message, 2_048) };
    payload.insert("message", Value::from(shown));

    let AuthPromptKind::Select(options) = &prompt.kind else {
        let placeholder = match &prompt.placeholder {
            _ if codex => example.unwrap_or_default().to_owned(),
            Some(placeholder) => bounded(Some(placeholder), example.unwrap_or_default(), 2_048),
            None => String::new(),
        };
        if !placeholder.is_empty() {
            payload.insert("placeholder", Value::from(placeholder));
        }
        return Ok((payload, None));
    };
    if options.is_empty() || options.len() > 32 {
        return Err(AuthFailure::new("Provider authentication supplied an invalid number of sign-in options."));
    }
    let mut seen = HashSet::new();
    let usable = |id: &str| !id.is_empty() && utf16_len(id) <= 256;
    if options.iter().any(|option| !usable(&option.id) || !seen.insert(option.id.as_str())) {
        return Err(AuthFailure::new("Provider authentication supplied invalid sign-in options."));
    }
    let mut values = HashMap::new();
    let shown = options.iter().enumerate().map(|(index, option)| {
        let number = index + 1;
        let id = format!("option-{number}");
        values.insert(id.clone(), option.id.clone());
        let (label, description) = match option.id.as_str() {
            "browser" if codex => ("Browser login".to_owned(), "Complete sign-in in your default browser.".to_owned()),
            "device_code" if codex => {
                ("Device code".to_owned(), "Use a short code on OpenAI's verification page.".to_owned())
            }
            _ if codex => (format!("Sign-in option {number}"), String::new()),
            _ => (
                bounded(Some(&option.label), &format!("Option {number}"), 256),
                bounded(option.description.as_deref(), "", 1_024),
            ),
        };
        let mut shown = Object::new();
        shown.insert("id", Value::from(id));
        shown.insert("label", Value::from(label));
        if !description.is_empty() {
            shown.insert("description", Value::from(description));
        }
        Value::Object(shown)
    });
    let shown: Vec<Value> = shown.collect();
    payload.insert("options", Value::Array(shown));
    Ok((payload, Some(values)))
}
