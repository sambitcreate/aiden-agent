//! `renderer-document-owner.ts` and `provider-auth-owner.ts`: the exact view of a window that
//! started a flow.
//!
//! A window's content can be rebuilt while its window stays. What was started from the old content
//! is revoked then: nothing is delivered to what replaced it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::Value;

use crate::auth_flow::{AuthOwner, AuthRequestError, RemoveListener};

const INACTIVE_DOCUMENT: &str = "Provider authentication must start from the active application document.";
const REVOKED: &str = "The renderer document is no longer active.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Delivers one notification to a view.
pub type Deliver = Arc<dyn Fn(&str, Value) + Send + Sync>;
type Listener = Arc<dyn Fn() + Send + Sync>;

/// The view a window shows.
#[derive(Clone)]
pub struct WindowDocument {
    /// Names this view. Another view of the same window has another id.
    pub id: String,
    /// Where its notifications go.
    pub deliver: Deliver,
}

impl std::fmt::Debug for WindowDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowDocument").field("id", &self.id).finish_non_exhaustive()
    }
}

#[derive(Default)]
struct WindowState {
    document: Option<WindowDocument>,
    epoch: u64,
    next_listener: u64,
    listeners: Vec<(u64, Listener)>,
}

/// A window, for what outlives one request from it.
#[derive(Clone)]
pub struct WindowDocuments {
    id: i64,
    state: Arc<Mutex<WindowState>>,
}

impl std::fmt::Debug for WindowDocuments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowDocuments").field("id", &self.id).finish_non_exhaustive()
    }
}

impl WindowDocuments {
    /// A window showing `document`.
    pub fn new(id: i64, document: WindowDocument) -> Self {
        Self { id, state: Arc::new(Mutex::new(WindowState { document: Some(document), ..WindowState::default() })) }
    }

    /// The window now shows something else: everything the old view started is revoked, even when
    /// the new view has the old one's id.
    pub fn replace(&self, document: WindowDocument) {
        self.invalidate(Some(document));
    }

    /// The window is gone.
    pub fn close(&self) {
        self.invalidate(None);
    }

    fn invalidate(&self, document: Option<WindowDocument>) {
        let listeners = {
            let mut state = lock(&self.state);
            state.document = document;
            state.epoch += 1;
            std::mem::take(&mut state.listeners)
        };
        for (_, listener) in listeners {
            notify(&listener);
        }
    }

    /// `providerAuthOwner`: captures the view a request came from.
    ///
    /// # Errors
    /// When that view is not the one the window shows now.
    pub fn auth_owner(&self, requested_from: Option<&str>) -> Result<WindowDocumentOwner, AuthRequestError> {
        let state = lock(&self.state);
        match &state.document {
            Some(document) if requested_from == Some(document.id.as_str()) => {
                Ok(WindowDocumentOwner { window: self.clone(), document: document.clone(), epoch: state.epoch })
            }
            _ => Err(AuthRequestError(INACTIVE_DOCUMENT.to_owned())),
        }
    }
}

/// Runs one revocation listener. One that fails must not keep the others from hearing of it.
fn notify(listener: &Listener) {
    drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener())));
}

/// One view of a window, as the owner of a flow.
#[derive(Debug, Clone)]
pub struct WindowDocumentOwner {
    window: WindowDocuments,
    document: WindowDocument,
    epoch: u64,
}

impl AuthOwner for WindowDocumentOwner {
    fn id(&self) -> i64 {
        self.window.id
    }
    fn document_id(&self) -> String {
        self.document.id.clone()
    }
    fn is_destroyed(&self) -> bool {
        lock(&self.window.state).epoch != self.epoch
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        if self.is_destroyed() {
            return Err(REVOKED.to_owned());
        }
        (self.document.deliver)(channel, payload);
        Ok(())
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> RemoveListener {
        let heard = AtomicBool::new(false);
        let once: Listener = Arc::new(move || {
            if !heard.swap(true, Ordering::SeqCst) {
                listener();
            }
        });
        let id = {
            let mut state = lock(&self.window.state);
            if state.epoch == self.epoch {
                let id = state.next_listener;
                state.next_listener += 1;
                state.listeners.push((id, once.clone()));
                Some(id)
            } else {
                None
            }
        };
        let Some(id) = id else {
            notify(&once);
            return Box::new(|| {});
        };
        let state = self.window.state.clone();
        Box::new(move || lock(&state).listeners.retain(|(other, _)| *other != id))
    }
}
