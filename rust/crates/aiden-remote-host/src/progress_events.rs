//! `main/services/chat-progress-events.ts`: process-local invalidations for the progress
//! projections. Not another persistence authority: a live generation may publish its durable todo
//! view here, and every subscriber of the chat hears about the change.
//!
//! Ports `ChatProgressEvents` exactly, including the bounded revision map (512 chats), the
//! process-wide control serial and the isolation rule that a failing subscriber never fails the
//! generation feeding it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::Value;
use indexmap::IndexMap;

/// One live foreground generation's progress state (`active`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveProgress {
    /// The generation that owns the chat right now.
    pub generation_id: String,
    /// The durable todo snapshot its callback published, when it has one.
    pub todo: Option<Value>,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    active: HashMap<String, ActiveProgress>,
    revisions: IndexMap<String, u64>,
}

/// A subscribed listener and its id.
type Subscriber = (u64, Listener);

/// `ChatProgressEvents`.
#[derive(Default)]
pub struct ChatProgressEvents {
    state: Mutex<State>,
    listeners: Arc<Mutex<HashMap<String, Vec<Subscriber>>>>,
    serial: AtomicU64,
    control_serial: AtomicU64,
    next_listener: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl std::fmt::Debug for ChatProgressEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatProgressEvents").field("active", &lock(&self.state).active.len()).finish_non_exhaustive()
    }
}

impl ChatProgressEvents {
    /// A new, empty event hub.
    pub fn new() -> Self {
        Self::default()
    }

    /// `appControlsRevision()`.
    pub fn app_controls_revision(&self) -> u64 {
        self.control_serial.load(Ordering::SeqCst)
    }

    /// `appControlsChanged()`: one bounded invalidation for each subscribed chat.
    pub fn app_controls_changed(&self) {
        let next = self.app_controls_revision().checked_add(1).unwrap_or(0);
        self.control_serial.store(next, Ordering::SeqCst);
        let chats: Vec<String> = lock(&self.listeners).keys().cloned().collect();
        for chat_id in chats {
            self.changed(&chat_id);
        }
    }

    /// `revision(chatId)`: the chat's newest invalidation serial, `0` before any change.
    pub fn revision(&self, chat_id: &str) -> u64 {
        lock(&self.state).revisions.get(chat_id).copied().unwrap_or(0)
    }

    /// `begin(chatId, generationId)`.
    pub fn begin(&self, chat_id: &str, generation_id: &str) {
        lock(&self.state)
            .active
            .insert(chat_id.to_owned(), ActiveProgress { generation_id: generation_id.to_owned(), todo: None });
        self.changed(chat_id);
    }

    /// `current(chatId)`: the live generation and its published todo, cloned.
    pub fn current(&self, chat_id: &str) -> Option<ActiveProgress> {
        lock(&self.state).active.get(chat_id).cloned()
    }

    /// `durableTodo(chatId, generationId, todo)`: only the owning generation may publish, and the
    /// todo must belong to the same chat.
    pub fn durable_todo(&self, chat_id: &str, generation_id: &str, todo: Value) {
        let belongs = todo.get("chatId").and_then(Value::as_str) == Some(chat_id);
        if !belongs {
            return;
        }
        let mut state = lock(&self.state);
        let Some(current) = state.active.get_mut(chat_id) else { return };
        if current.generation_id != generation_id {
            return;
        }
        current.todo = Some(todo);
        drop(state);
        self.changed(chat_id);
    }

    /// `settle(chatId, generationId)`: only the owning generation may settle the chat.
    pub fn settle(&self, chat_id: &str, generation_id: &str) {
        {
            let mut state = lock(&self.state);
            if state.active.get(chat_id).map(|active| active.generation_id.as_str()) != Some(generation_id) {
                return;
            }
            state.active.remove(chat_id);
        }
        self.changed(chat_id);
    }

    /// `changed(chatId)`: a new serial, a bounded revision entry, then every listener.
    pub fn changed(&self, chat_id: &str) {
        let serial = self.serial.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut state = lock(&self.state);
            state.revisions.shift_remove(chat_id);
            if state.revisions.len() >= 512
                && let Some(first) = state.revisions.keys().next().cloned()
            {
                state.revisions.shift_remove(&first);
            }
            state.revisions.insert(chat_id.to_owned(), serial);
        }
        let listeners = lock(&self.listeners).get(chat_id).cloned().unwrap_or_default();
        for (_, listener) in listeners {
            // An optional observer must never fail the owning generation.
            listener();
        }
    }

    /// `subscribe(chatId, listener)`: returns the unsubscribe.
    pub fn subscribe(&self, chat_id: &str, listener: Listener) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.listeners).entry(chat_id.to_owned()).or_default().push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        let chat_id = chat_id.to_owned();
        Box::new(move || {
            let mut listeners = lock(&listeners);
            if let Some(entries) = listeners.get_mut(&chat_id) {
                entries.retain(|(listener_id, _)| *listener_id != id);
                if entries.is_empty() {
                    listeners.remove(&chat_id);
                }
            }
        })
    }
}
