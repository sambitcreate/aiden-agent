//! `codex-auth-session.ts` and `provider-auth-session.ts`: one sign-in as its settings surface sees
//! it. The two sessions follow the same rules; only the provider differs.
//!
//! The session subscribes to every notification before it can start, keeps only its own flow's, and
//! lets go of its listeners on either terminal notification, a failed start or disposal. Once
//! cancelling, no prompt, event or answer of that flow gets through, whatever the cancellation
//! request comes back with.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Object, Value};

use crate::auth_flow::{AUTH_DONE_CHANNEL, AUTH_ERROR_CHANNEL, AUTH_EVENT_CHANNEL, AUTH_PROMPT_CHANNEL};
use crate::auth_flow::{AuthOption, AuthPromptKind, AuthResponseRequest, CancelOutcome, RemoveListener};
use crate::codex_auth_view_state::{CodexAuthEvent, CodexAuthNotice, CodexAuthPrompt};

const PROVIDER_ID: &str = "openai-codex";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Receives the answer to a request.
pub type Answer<T> = Box<dyn FnOnce(Result<T, String>) + Send>;
/// Receives a notification's payload.
pub type NotificationHandler = Arc<dyn Fn(&Value) + Send + Sync>;

/// The flow a request is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthRequest {
    /// The flow.
    pub flow_id: String,
    /// The provider.
    pub provider_id: String,
}

/// `CodexAuthSessionApi`: the coordinator, as the window reaches it. Each request answers once.
pub trait CodexAuthSessionApi: Send + Sync {
    /// `providers:auth:start`.
    fn start(&self, request: CodexAuthRequest, answer: Answer<()>);
    /// `providers:auth:respond`.
    fn respond(&self, request: AuthResponseRequest, answer: Answer<()>);
    /// `providers:auth:cancel`.
    fn cancel(&self, request: CodexAuthRequest, answer: Answer<CancelOutcome>);
    /// Listens to one of `auth_flow`'s notification channels.
    ///
    /// # Errors
    /// When the channel cannot be listened to.
    fn subscribe(&self, channel: &'static str, handler: NotificationHandler) -> Result<RemoveListener, String>;
}

/// `ProviderAuthDone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthDone {
    /// The sign-in was stopped.
    pub cancelled: bool,
    /// Signed in, with something less than everything.
    pub warning: Option<String>,
}

/// `ProviderAuthError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthError {
    /// Why, as a code.
    pub code: String,
    /// Why, for the person.
    pub message: String,
}

/// `CodexAuthSessionHandlers`.
pub trait CodexAuthSessionHandlers: Send + Sync {
    /// A question for the person.
    fn on_prompt(&self, prompt: CodexAuthPrompt);
    /// Something to do or know.
    fn on_event(&self, event: CodexAuthEvent);
    /// The sign-in ended without an error.
    fn on_done(&self, done: CodexAuthDone);
    /// The sign-in failed.
    fn on_error(&self, error: CodexAuthError);
}

#[derive(Default)]
struct State {
    disposed: bool,
    started: bool,
    cancel_requested: bool,
    /// Waiters of the cancellation under way.
    cancelling: Option<Vec<Answer<CancelOutcome>>>,
    /// How an acknowledged cancellation was answered.
    cancelled: Option<CancelOutcome>,
    released: bool,
    current_prompt: Option<String>,
    pending_responses: HashSet<String>,
    listeners: Vec<RemoveListener>,
}

struct Inner {
    flow_id: String,
    provider_id: String,
    api: Arc<dyn CodexAuthSessionApi>,
    handlers: Arc<dyn CodexAuthSessionHandlers>,
    state: Mutex<State>,
}

/// `CodexAuthSession`.
#[derive(Clone)]
pub struct CodexAuthSession(Arc<Inner>);

impl std::fmt::Debug for CodexAuthSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexAuthSession").field("flow_id", &self.0.flow_id).finish_non_exhaustive()
    }
}

impl CodexAuthSession {
    /// `createCodexAuthSession`.
    ///
    /// # Errors
    /// When a notification cannot be listened to; nothing stays subscribed then.
    pub fn new(
        api: Arc<dyn CodexAuthSessionApi>,
        handlers: Arc<dyn CodexAuthSessionHandlers>,
        flow_id: String,
    ) -> Result<Self, String> {
        Self::for_provider(api, handlers, flow_id, PROVIDER_ID)
    }

    /// `createProviderAuthSession`: the same session for `provider_id`.
    ///
    /// # Errors
    /// When a notification cannot be listened to; nothing stays subscribed then.
    pub fn for_provider(
        api: Arc<dyn CodexAuthSessionApi>,
        handlers: Arc<dyn CodexAuthSessionHandlers>,
        flow_id: String,
        provider_id: &str,
    ) -> Result<Self, String> {
        let provider_id = provider_id.to_owned();
        let session = Self(Arc::new(Inner { flow_id, provider_id, api, handlers, state: Mutex::default() }));
        for (channel, deliver) in [
            (AUTH_PROMPT_CHANNEL, Inner::prompt as fn(&Inner, &Object)),
            (AUTH_EVENT_CHANNEL, Inner::event),
            (AUTH_DONE_CHANNEL, Inner::done),
            (AUTH_ERROR_CHANNEL, Inner::error),
        ] {
            let inner = Arc::downgrade(&session.0);
            let handler: NotificationHandler = Arc::new(move |payload| {
                let (Some(inner), Some(payload)) = (inner.upgrade(), payload.as_object()) else { return };
                if inner.matches(payload) {
                    deliver(&inner, payload);
                }
            });
            match session.0.api.subscribe(channel, handler) {
                Ok(remove) => lock(&session.0.state).listeners.push(remove),
                Err(error) => {
                    session.dispose();
                    return Err(error);
                }
            }
        }
        Ok(session)
    }

    /// The flow's unguessable id.
    pub fn flow_id(&self) -> &str {
        &self.0.flow_id
    }
    /// It can still receive something.
    pub fn is_active(&self) -> bool {
        !lock(&self.0.state).disposed
    }
    /// A cancellation was asked for, and the flow has not ended.
    pub fn is_cancelling(&self) -> bool {
        let state = lock(&self.0.state);
        !state.disposed && state.cancel_requested
    }
    /// This prompt is the one to answer.
    pub fn is_current_prompt(&self, prompt_id: &str) -> bool {
        let state = lock(&self.0.state);
        !state.disposed && !state.cancel_requested && state.current_prompt.as_deref() == Some(prompt_id)
    }

    /// Starts the flow, once.
    pub fn start(&self, answer: Answer<()>) {
        let refused = {
            let mut state = lock(&self.0.state);
            state.disposed || std::mem::replace(&mut state.started, true)
        };
        if refused {
            return answer(Err(self.0.unavailable("session")));
        }
        let session = self.clone();
        self.0.api.start(
            self.request(),
            Box::new(move |result| {
                if result.is_err() {
                    session.dispose();
                }
                answer(result);
            }),
        );
    }

    /// Answers the current prompt. One answer at a time.
    pub fn respond(&self, prompt_id: &str, value: &str, answer: Answer<()>) {
        let refusal = {
            let mut state = lock(&self.0.state);
            if state.disposed {
                Some("session")
            } else if state.cancel_requested
                || state.current_prompt.as_deref() != Some(prompt_id)
                || !state.pending_responses.insert(prompt_id.to_owned())
            {
                Some("prompt")
            } else {
                None
            }
        };
        if let Some(refusal) = refusal {
            return answer(Err(self.0.unavailable(refusal)));
        }
        let (inner, prompt) = (self.0.clone(), prompt_id.to_owned());
        self.0.api.respond(
            AuthResponseRequest {
                flow_id: self.0.flow_id.clone(),
                provider_id: self.0.provider_id.clone(),
                prompt_id: prompt_id.to_owned(),
                value: value.to_owned(),
            },
            Box::new(move |result| {
                lock(&inner.state).pending_responses.remove(&prompt);
                answer(result);
            }),
        );
    }

    /// Cancels the flow. One request serves every caller; only a failed one can
    /// be tried again.
    pub fn cancel(&self, answer: Answer<CancelOutcome>) {
        {
            let mut state = lock(&self.0.state);
            if state.disposed {
                drop(state);
                return answer(Err(self.0.unavailable("session")));
            }
            state.cancel_requested = true;
            state.current_prompt = None;
            state.pending_responses.clear();
            if let Some(outcome) = state.cancelled {
                drop(state);
                return answer(Ok(outcome));
            }
            if let Some(waiting) = &mut state.cancelling {
                waiting.push(answer);
                return;
            }
            state.cancelling = Some(vec![answer]);
        }
        let inner = self.0.clone();
        self.0.api.cancel(
            self.request(),
            Box::new(move |result| {
                let waiting = {
                    let mut state = lock(&inner.state);
                    state.cancelled = result.as_ref().ok().copied();
                    state.cancelling.take().unwrap_or_default()
                };
                for answer in waiting {
                    answer(result.clone());
                }
            }),
        );
    }

    /// Stops listening.
    pub fn dispose(&self) {
        self.0.dispose();
    }

    fn request(&self) -> CodexAuthRequest {
        CodexAuthRequest { flow_id: self.0.flow_id.clone(), provider_id: self.0.provider_id.clone() }
    }
}

fn text(payload: &Object, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn select_options(payload: &Object) -> Vec<AuthOption> {
    let options = payload.get("options").and_then(Value::as_array);
    options
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|option| {
            Some(AuthOption {
                id: text(option, "id")?,
                label: text(option, "label")?,
                description: text(option, "description"),
            })
        })
        .collect()
}

impl Inner {
    /// What a request gets once `what` (the session or its prompt) is gone.
    fn unavailable(&self, what: &str) -> String {
        let setup = if self.provider_id == PROVIDER_ID { "ChatGPT sign-in" } else { "Provider setup" };
        format!("{setup} {what} is unavailable.")
    }

    fn matches(&self, payload: &Object) -> bool {
        !lock(&self.state).disposed
            && payload.get("flowId").and_then(Value::as_str) == Some(self.flow_id.as_str())
            && payload.get("providerId").and_then(Value::as_str) == Some(self.provider_id.as_str())
    }

    fn dispose(&self) {
        let listeners = {
            let mut state = lock(&self.state);
            if state.disposed {
                return;
            }
            state.disposed = true;
            state.current_prompt = None;
            state.pending_responses.clear();
            std::mem::take(&mut state.listeners)
        };
        for remove in listeners {
            remove();
        }
    }

    fn prompt(&self, payload: &Object) {
        let Some(prompt_id) = text(payload, "promptId") else { return };
        let kind = match payload.get("type").and_then(Value::as_str) {
            Some("secret") => AuthPromptKind::Secret,
            Some("manual_code") => AuthPromptKind::ManualCode,
            Some("select") => AuthPromptKind::Select(select_options(payload)),
            _ => AuthPromptKind::Text,
        };
        {
            let mut state = lock(&self.state);
            if state.disposed || state.cancel_requested {
                return;
            }
            state.current_prompt = Some(prompt_id.clone());
        }
        self.handlers.on_prompt(CodexAuthPrompt {
            flow_id: self.flow_id.clone(),
            provider_id: self.provider_id.clone(),
            prompt_id,
            kind,
            message: text(payload, "message").unwrap_or_default(),
            placeholder: text(payload, "placeholder"),
        });
    }

    fn event(&self, payload: &Object) {
        if lock(&self.state).cancel_requested {
            return;
        }
        let message = text(payload, "message").unwrap_or_default();
        let url = text(payload, "url").unwrap_or_default();
        let notice = match payload.get("type").and_then(Value::as_str) {
            Some("auth_url") => CodexAuthNotice::AuthUrl { url, instructions: text(payload, "instructions") },
            Some("browser_open_failed") => CodexAuthNotice::BrowserOpenFailed { url, message },
            Some("device_code") => CodexAuthNotice::DeviceCode {
                user_code: text(payload, "userCode").unwrap_or_default(),
                verification_uri: text(payload, "verificationUri").unwrap_or_default(),
                expires_in_seconds: payload
                    .get("expiresInSeconds")
                    .and_then(Value::as_f64)
                    .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                    .map(|seconds| seconds.round() as u64),
            },
            _ => CodexAuthNotice::Status { message },
        };
        self.handlers.on_event(CodexAuthEvent {
            flow_id: self.flow_id.clone(),
            provider_id: self.provider_id.clone(),
            notice,
        });
    }

    fn done(&self, payload: &Object) {
        self.dispose();
        self.handlers.on_done(CodexAuthDone {
            cancelled: payload.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
            warning: text(payload, "warning"),
        });
    }

    fn error(&self, payload: &Object) {
        self.dispose();
        self.handlers.on_error(CodexAuthError {
            code: text(payload, "code").unwrap_or_default(),
            message: text(payload, "message").unwrap_or_default(),
        });
    }
}

/// `releaseCodexAuthSession`: cancels the flow when its surface goes away. The terminal listeners
/// stay after an acknowledged cancellation, because one that came too late still ends in a stored
/// credential the provider list must show. If the request itself fails no terminal notification can
/// be relied on, so the listeners go at once.
pub fn release_codex_auth_session(session: Option<&CodexAuthSession>) {
    let Some(session) = session else { return };
    if std::mem::replace(&mut lock(&session.0.state).released, true) {
        return;
    }
    let released = session.clone();
    session.cancel(Box::new(move |result| {
        if result.is_err() {
            released.dispose();
        }
    }));
}

/// `handleCodexAuthTerminal`: the shared provider list always follows the end of a flow; the surface
/// only while it is still there.
pub fn handle_codex_auth_terminal(refresh_provider_state: impl FnOnce(), mounted: bool, update_view: impl FnOnce()) {
    refresh_provider_state();
    if mounted {
        update_view();
    }
}
