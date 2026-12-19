//! Per-sender keyed reset registry (`main/handlers/design-canvas-sender-resets.ts`).
//!
//! Runs registered cleanup callbacks when a window reloads (`did-navigate`), crashes
//! (`render-process-gone`), or is destroyed (`destroyed`). One callback per key per sender;
//! registering a key again replaces its callback without adding duplicate listeners.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

/// Sender reset event names.
pub const RESET_EVENTS: [&str; 3] = ["did-navigate", "render-process-gone", "destroyed"];

/// Callback executed on sender reset; may return an error message.
pub type ResetCallback = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Event listener attached to a [`ResettableSender`].
pub type SenderEventListener = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Abstract event-emitting sender (window WebContents in Electron).
pub trait ResettableSender: Send + Sync {
    /// Stable identity of this sender (analogous to object identity in a JS WeakMap).
    fn sender_id(&self) -> u64;
    /// Attach a persistent listener for `event`.
    fn on(&self, event: &'static str, listener: SenderEventListener);
    /// Attach a one-shot listener for `event`.
    fn once(&self, event: &'static str, listener: SenderEventListener);
}

type KeyedCallbacks = Arc<Mutex<IndexMap<String, ResetCallback>>>;

/// Tracks per-sender keyed reset callbacks and attaches at most one listener per reset event
/// to each sender.
#[derive(Default)]
pub struct SenderResets {
    senders: Arc<Mutex<HashMap<u64, KeyedCallbacks>>>,
}

impl SenderResets {
    /// Create a new empty sender-reset registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently tracked senders (entries are removed when `destroyed` fires).
    pub fn tracked_senders(&self) -> usize {
        self.senders.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Register (or replace) the reset callback for `key` on `sender`.
    pub fn register(&self, sender: &dyn ResettableSender, key: impl Into<String>, reset: ResetCallback) {
        let sender_id = sender.sender_id();
        let mut guard = self.senders.lock().unwrap_or_else(|e| e.into_inner());
        let keyed = if let Some(existing) = guard.get(&sender_id) {
            Arc::clone(existing)
        } else {
            let map: KeyedCallbacks = Arc::new(Mutex::new(IndexMap::new()));
            guard.insert(sender_id, Arc::clone(&map));
            drop(guard);
            let run_map = Arc::clone(&map);
            let run: SenderEventListener = Arc::new(move || {
                let callbacks: Vec<ResetCallback> = {
                    let g = run_map.lock().unwrap_or_else(|e| e.into_inner());
                    g.values().cloned().collect()
                };
                let mut first_error: Option<String> = None;
                for cb in callbacks {
                    if let Err(err) = cb()
                        && first_error.is_none()
                    {
                        first_error = Some(err);
                    }
                }
                match first_error {
                    Some(err) => Err(err),
                    None => Ok(()),
                }
            });
            let senders_for_destroy = Arc::clone(&self.senders);
            let run_for_destroy = Arc::clone(&run);
            let on_destroy: SenderEventListener = Arc::new(move || {
                let result = run_for_destroy();
                senders_for_destroy.lock().unwrap_or_else(|e| e.into_inner()).remove(&sender_id);
                result
            });
            sender.on("did-navigate", Arc::clone(&run));
            sender.on("render-process-gone", run);
            sender.once("destroyed", on_destroy);
            map
        };
        let mut map_guard = keyed.lock().unwrap_or_else(|e| e.into_inner());
        map_guard.insert(key.into(), reset);
    }
}
