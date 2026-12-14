//! Reusable incognito/private browser session with serialized cleanup
//! (`main/services/browser/private-session.ts`).
//!
//! Electron retains sessions for the process lifetime, so one private session is reused and each
//! last-close `clear()` wipes it before the next `open()`.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;

/// Private session handle whose storage, cache, and HTTP auth cache can be cleared.
#[async_trait::async_trait]
pub trait PrivateSessionHandle: Send + Sync {
    /// Clear cookies/storage data.
    async fn clear_storage_data(&self) -> Result<(), String>;
    /// Clear HTTP cache.
    async fn clear_cache(&self) -> Result<(), String>;
    /// Clear HTTP auth cache (Basic/NTLM).
    async fn clear_auth_cache(&self) -> Result<(), String>;
}

type Outcome = Option<Result<(), String>>;

/// One link of the TS `this.cleanup` promise chain: `None` while pending.
#[derive(Clone)]
struct Cleanup {
    id: u64,
    done: watch::Receiver<Outcome>,
}

impl Cleanup {
    fn settled(id: u64) -> Self {
        let (_tx, done) = watch::channel(Some(Ok(())));
        Self { id, done }
    }

    async fn wait(mut self) -> Result<(), String> {
        match self.done.wait_for(Option::is_some).await {
            Ok(outcome) => outcome.clone().unwrap_or(Ok(())),
            // The cleanup task went away without settling (runtime shutdown).
            Err(_) => Err("Private browsing cleanup did not finish.".to_owned()),
        }
    }
}

struct State<T> {
    session: Option<Arc<T>>,
    cleanup: Cleanup,
}

/// `BrowserPrivateSession`: reuses a single private session; `open` waits for every cleanup.
pub struct BrowserPrivateSession<T: PrivateSessionHandle + 'static> {
    create: Box<dyn Fn() -> Arc<T> + Send + Sync>,
    state: Mutex<State<T>>,
}

impl<T: PrivateSessionHandle + 'static> BrowserPrivateSession<T> {
    /// `new BrowserPrivateSession(create)`: `create` runs on the first open.
    pub fn new(create: impl Fn() -> Arc<T> + Send + Sync + 'static) -> Self {
        Self { create: Box::new(create), state: Mutex::new(State { session: None, cleanup: Cleanup::settled(0) }) }
    }

    /// `open(open)`: waits until the latest cleanup settles (a failed cleanup refuses the tab
    /// rather than expose the old state), then runs `f` on the one reused session.
    pub async fn open<R>(&self, f: impl FnOnce(Arc<T>) -> R) -> Result<R, String> {
        loop {
            let cleanup = self.state.lock().unwrap_or_else(PoisonError::into_inner).cleanup.clone();
            let id = cleanup.id;
            cleanup.wait().await?;
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.cleanup.id != id {
                continue;
            }
            // Register the tab in this same turn, before a last-close can start cleanup.
            let session = Arc::clone(state.session.get_or_insert_with(|| (self.create)()));
            drop(state);
            return Ok(f(session));
        }
    }

    /// `clear()`: closing a tab is synchronous; the wipe chains after any earlier cleanup (its
    /// failure ignored) and waits for storage, cache and HTTP auth even when one fails first.
    /// Needs a Tokio runtime.
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = state.session.clone() else { return };
        let previous = state.cleanup.clone();
        let (tx, done) = watch::channel(None);
        state.cleanup = Cleanup { id: previous.id + 1, done };
        drop(state);
        tokio::spawn(async move {
            drop(previous.wait().await);
            let (storage, cache, auth) =
                tokio::join!(session.clear_storage_data(), session.clear_cache(), session.clear_auth_cache());
            let outcome = storage.and(cache).and(auth);
            drop(tx.send(Some(outcome)));
        });
    }
}
