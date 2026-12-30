//! One sign-in at a time and who it belongs to: the coordinator ([`crate::auth_flow`]) with the
//! app's window, or the terminal of `aiden auth login`, as its owner.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{IdSource as _, RandomIds};
use aiden_json::Value;

use crate::auth_flow::{
    AuthFlowCoordinator, AuthFlowDependencies, AuthOwner, AuthResponseRequest, AuthStartRequest, AuthType,
    CancelOutcome, LogoutBackend, RemoveListener,
};
use crate::codex_auth_session::{
    Answer, CodexAuthRequest, CodexAuthSession, CodexAuthSessionApi, CodexAuthSessionHandlers, NotificationHandler,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type InvalidationListener = Box<dyn Fn() + Send + Sync>;

/// The owner of a flow: it hands each notification to the open session.
struct Window {
    next: Mutex<u64>,
    listeners: Mutex<BTreeMap<u64, (String, NotificationHandler)>>,
    invalidation: Arc<Mutex<BTreeMap<u64, InvalidationListener>>>,
    document_id: Mutex<String>,
    closed: AtomicBool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            next: Mutex::default(),
            listeners: Mutex::default(),
            invalidation: Arc::default(),
            document_id: Mutex::new("main-window".to_owned()),
            closed: AtomicBool::new(false),
        }
    }
}

impl Window {
    fn invalidate_document(&self, next_document_id: Option<&str>) {
        let listeners: Vec<InvalidationListener> =
            std::mem::take(&mut *lock(&self.invalidation)).into_values().collect();
        let next = next_document_id.map(str::to_owned).unwrap_or_else(|| RandomIds.uuid());
        *lock(&self.document_id) = next;
        for listener in listeners {
            listener();
        }
    }

    fn set_document_id(&self, document_id: &str) {
        *lock(&self.document_id) = document_id.to_owned();
    }
}

impl AuthOwner for Window {
    fn id(&self) -> i64 {
        1
    }
    fn document_id(&self) -> String {
        lock(&self.document_id).clone()
    }
    fn is_destroyed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        // Handlers unsubscribe while they run, so none is called under the lock.
        let handlers: Vec<NotificationHandler> = lock(&self.listeners)
            .values()
            .filter(|(name, _)| name == channel)
            .map(|(_, handler)| Arc::clone(handler))
            .collect();
        for handler in handlers {
            handler(&payload);
        }
        Ok(())
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> RemoveListener {
        let mut next = lock(&self.next);
        *next += 1;
        let id = *next;
        drop(next);
        lock(&self.invalidation).insert(id, listener);
        let invalidation = Arc::clone(&self.invalidation);
        Box::new(move || {
            lock(&invalidation).remove(&id);
        })
    }
}

/// The app's sign-ins, one at a time (`providerAuthFlow`).
pub struct SignIns {
    flow: AuthFlowCoordinator,
    window: Arc<Window>,
}

impl std::fmt::Debug for SignIns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIns").finish_non_exhaustive()
    }
}

impl SignIns {
    /// The sign-ins `flow` describes.
    pub fn new(flow: AuthFlowDependencies) -> Arc<Self> {
        Arc::new(Self { flow: AuthFlowCoordinator::new(flow), window: Arc::default() })
    }

    /// `createProviderAuthSession`: a session of `provider_id`, with its account or with a key, whose
    /// notifications reach `handlers`.
    ///
    /// # Errors
    /// The notifications cannot be listened to.
    pub fn session(
        self: &Arc<Self>,
        provider_id: &str,
        auth_type: AuthType,
        flow: String,
        handlers: Arc<dyn CodexAuthSessionHandlers>,
    ) -> Result<CodexAuthSession, String> {
        CodexAuthSession::for_provider(Arc::new(Api(Arc::clone(self), auth_type)), handlers, flow, provider_id)
    }

    /// `providers:logout`.
    ///
    /// # Errors
    /// A sign-in is under way, or the credential was not removed.
    pub fn logout(&self, provider_id: &str) -> Result<(), String> {
        self.flow.logout(provider_id).map(|_| ()).map_err(|error| error.0)
    }

    /// [`Self::logout`] of a provider whose sign-out the app brings as `backend`. It takes the same
    /// turn, and [`Self::shutdown`] waits for it.
    ///
    /// # Errors
    /// As [`Self::logout`].
    pub fn logout_through(&self, provider_id: &str, backend: Arc<dyn LogoutBackend>) -> Result<(), String> {
        self.flow.logout_through(provider_id, |_| Ok(backend)).map(|_| ()).map_err(|error| error.0)
    }

    /// Invalidates the current document/window owner: suppresses and aborts any active sign-in
    /// (preventing a late callback from committing) without permanently disposing the coordinator,
    /// so a reloaded or reopened window can start fresh sign-ins.
    pub fn invalidate_document(&self, next_document_id: Option<&str>) {
        self.window.invalidate_document(next_document_id);
    }

    /// Aligns the auth owner's document id with the window's active document id.
    pub fn set_document_id(&self, document_id: &str) {
        self.window.set_document_id(document_id);
    }

    /// `providerAuthFlow.shutdown()`: ends a sign-in under way and waits for a credential that is
    /// being saved. Only the first call waits: a caller with a deadline gave up on purpose.
    pub fn shutdown(&self) {
        if self.window.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.flow.shutdown();
    }
}

/// The coordinator as a session reaches it. None of these waits for the sign-in itself.
struct Api(Arc<SignIns>, AuthType);

impl Api {
    fn start_request(&self, request: CodexAuthRequest) -> AuthStartRequest {
        AuthStartRequest { flow_id: request.flow_id, provider_id: request.provider_id, auth_type: self.1 }
    }
}

impl CodexAuthSessionApi for Api {
    fn start(&self, request: CodexAuthRequest, answer: Answer<()>) {
        let owner = Arc::clone(&self.0.window) as Arc<dyn AuthOwner>;
        answer(self.0.flow.start(owner, &self.start_request(request)).map_err(|error| error.0));
    }
    fn respond(&self, request: AuthResponseRequest, answer: Answer<()>) {
        answer(self.0.flow.respond(self.0.window.as_ref(), &request).map_err(|error| error.0));
    }
    fn cancel(&self, request: CodexAuthRequest, answer: Answer<CancelOutcome>) {
        answer(self.0.flow.cancel(self.0.window.as_ref(), &self.start_request(request)).map_err(|error| error.0));
    }
    fn subscribe(&self, channel: &'static str, handler: NotificationHandler) -> Result<RemoveListener, String> {
        let window = &self.0.window;
        let id = {
            let mut next = lock(&window.next);
            *next += 1;
            *next
        };
        lock(&window.listeners).insert(id, (channel.to_owned(), handler));
        let window = Arc::downgrade(window);
        Ok(Box::new(move || {
            if let Some(window) = window.upgrade() {
                lock(&window.listeners).remove(&id);
            }
        }))
    }
}
