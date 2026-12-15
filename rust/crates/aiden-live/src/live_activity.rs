//! Ported from renderer/lib/live-activity.test.ts (implementation: `renderer/lib/live-activity.ts`)

use std::sync::{Arc, Mutex};

/// Callback used by Live activity entries.
pub type ActivityCallback = Arc<dyn Fn() + Send + Sync>;
/// Listener notified when the shown activity changes.
pub type ActivityListener = Arc<dyn Fn() + Send + Sync>;

/// What Aiden Live is doing that needs the floating ribbon's attention.
#[derive(Clone)]
pub enum LiveActivity {
    /// Acting inside Aiden.
    Acting {
        /// Short present-tense label.
        label: String,
        /// Stops what Live is doing and gives control back.
        take_over: ActivityCallback,
    },
    /// Waiting on a tool approval.
    Approval {
        /// Approval id.
        id: String,
        /// What the chat wants to do.
        title: String,
        /// The chat it is in.
        chat_title: String,
        /// True once Live has read it out and listens for voice.
        voice: bool,
        /// Allow once, when the card offers it.
        allow: Option<ActivityCallback>,
        /// Deny the approval.
        deny: ActivityCallback,
    },
    /// Waiting for a spoken confirmation of a guarded action.
    Confirm {
        /// Prompt id.
        id: String,
        /// The guarded action.
        label: String,
        /// Confirm the action.
        confirm: ActivityCallback,
        /// Cancel the action.
        cancel: ActivityCallback,
    },
}

impl LiveActivity {
    fn priority(&self) -> u8 {
        match self {
            Self::Approval { .. } => 3,
            Self::Confirm { .. } => 2,
            Self::Acting { .. } => 1,
        }
    }
}

struct Entry {
    source: String,
    activity: LiveActivity,
    order: u64,
}

/// The ribbon's priority store: approval over confirm over acting, newest wins ties.
#[derive(Default)]
pub struct LiveActivityStore {
    entries: Vec<Entry>,
    listeners: Vec<(usize, ActivityListener)>,
    next_listener: usize,
    order: u64,
    current: Option<LiveActivity>,
}

impl LiveActivityStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets or replaces one source's activity; None clears it.
    pub fn set(&mut self, source: &str, activity: Option<LiveActivity>) {
        for listener in self.apply(source, activity) {
            listener();
        }
    }

    /// [`Self::set`] on a shared store. Listeners run after the lock is released, so one may read
    /// the store or answer what it shows.
    pub fn set_shared(store: &Mutex<Self>, source: &str, activity: Option<LiveActivity>) {
        let listeners = store.lock().unwrap_or_else(|e| e.into_inner()).apply(source, activity);
        for listener in listeners {
            listener();
        }
    }

    /// Applies a change and returns the listeners to call.
    fn apply(&mut self, source: &str, activity: Option<LiveActivity>) -> Vec<ActivityListener> {
        match activity {
            Some(activity) => {
                self.order += 1;
                let order = self.order;
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.source == source) {
                    entry.activity = activity;
                    entry.order = order;
                } else {
                    self.entries.push(Entry { source: source.to_owned(), activity, order });
                }
            }
            None => {
                let before = self.entries.len();
                self.entries.retain(|entry| entry.source != source);
                if self.entries.len() == before {
                    return Vec::new();
                }
            }
        }
        self.recompute()
    }

    /// The entry the ribbon shows: highest priority, then the newest.
    pub fn get(&self) -> Option<&LiveActivity> {
        self.current.as_ref()
    }

    /// Adds a listener; returns its id for [`Self::unsubscribe`].
    pub fn subscribe(&mut self, listener: ActivityListener) -> usize {
        self.next_listener += 1;
        let id = self.next_listener;
        self.listeners.push((id, listener));
        id
    }

    /// Removes a listener by id.
    pub fn unsubscribe(&mut self, id: usize) {
        self.listeners.retain(|(listener_id, _)| *listener_id != id);
    }

    fn recompute(&mut self) -> Vec<ActivityListener> {
        let mut best: Option<&Entry> = None;
        for entry in &self.entries {
            best = match best {
                None => Some(entry),
                Some(current) => {
                    if entry.activity.priority() > current.activity.priority()
                        || (entry.activity.priority() == current.activity.priority() && entry.order > current.order)
                    {
                        Some(entry)
                    } else {
                        Some(current)
                    }
                }
            };
        }
        self.current = best.map(|entry| entry.activity.clone());
        self.listeners.iter().map(|(_, listener)| Arc::clone(listener)).collect()
    }
}
