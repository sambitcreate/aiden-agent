//! Port of `main/handlers/transcript-images.ts`: attended, document-owned transcript image
//! loads. At most 4 at once per document and 8 in all; a document that goes away (reload,
//! close) aborts its pending loads; nothing is cached and no permission persists.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// `The image's window is no longer active.`
pub const NO_LONGER_ACTIVE: &str = "The image's window is no longer active.";
/// `Wait for the other images to finish loading.`
pub const WAIT_FOR_OTHERS: &str = "Wait for the other images to finish loading.";

const PER_DOCUMENT: usize = 4;
const TOTAL: usize = 8;

/// An abort signal a fetch can watch.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal(Arc<AtomicBool>);

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn abort(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn aborted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Removes an invalidation listener.
pub type Unsubscribe = Box<dyn FnOnce() + Send>;

/// `RendererDocumentOwner` (the fields the handler reads): the view that asked.
pub trait DocumentOwner: Send + Sync {
    fn id(&self) -> u64;
    fn document_id(&self) -> String;
    fn is_destroyed(&self) -> bool;
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Unsubscribe;
}

/// `chat:loadTranscriptImage`.
#[derive(Debug, Default)]
pub struct TranscriptImageHandler {
    active: Mutex<BTreeMap<String, usize>>,
}

/// A taken slot: dropping it unsubscribes from invalidation and gives the slot back, however
/// the load ends (TS `finally`), a panicking fetch included.
struct Slot<'a> {
    active: &'a Mutex<BTreeMap<String, usize>>,
    key: String,
    unsubscribe: Option<Unsubscribe>,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        let remaining = active.get(&self.key).copied().unwrap_or(1).saturating_sub(1);
        if remaining > 0 {
            active.insert(self.key.clone(), remaining);
        } else {
            active.remove(&self.key);
        }
    }
}

impl TranscriptImageHandler {
    pub fn new() -> Self {
        Self::default()
    }

    /// `chat:loadTranscriptImage` as registered: resolves the sender's document with `owner`
    /// (TS `deps.owner(event)`, which refuses a foreign sender), then loads.
    pub fn handle<E: ?Sized, O: DocumentOwner, T>(
        &self,
        event: &E,
        owner: impl FnOnce(&E) -> Result<O, String>,
        fetch: impl FnOnce(AbortSignal) -> Result<T, String>,
    ) -> Result<T, String> {
        let owner = owner(event)?;
        self.load(&owner, fetch)
    }

    /// Loads `value` for `owner` with `fetch`, which watches the signal it is given.
    pub fn load<T>(
        &self,
        owner: &dyn DocumentOwner,
        fetch: impl FnOnce(AbortSignal) -> Result<T, String>,
    ) -> Result<T, String> {
        if owner.is_destroyed() {
            return Err(NO_LONGER_ACTIVE.to_owned());
        }
        let key = format!("{}:{}", owner.id(), owner.document_id());
        let mut slot = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            let mine = active.get(&key).copied().unwrap_or(0);
            let all: usize = active.values().sum();
            if mine >= PER_DOCUMENT || all >= TOTAL {
                return Err(WAIT_FOR_OTHERS.to_owned());
            }
            active.insert(key.clone(), mine + 1);
            Slot { active: &self.active, key, unsubscribe: None }
        };
        let signal = AbortSignal::new();
        let watched = signal.clone();
        slot.unsubscribe = Some(owner.on_invalidated(Box::new(move || watched.abort())));
        if signal.aborted() {
            return Err(NO_LONGER_ACTIVE.to_owned());
        }
        let image = fetch(signal)?;
        drop(slot);
        if owner.is_destroyed() { Err(NO_LONGER_ACTIVE.to_owned()) } else { Ok(image) }
    }

    /// Loads in flight now (tests and diagnostics).
    pub fn in_flight(&self) -> usize {
        self.active.lock().unwrap_or_else(PoisonError::into_inner).values().sum()
    }
}
