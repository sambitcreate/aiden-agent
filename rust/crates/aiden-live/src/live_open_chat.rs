//! Ported from renderer/lib/live-open-chat.test.ts (implementation: `renderer/lib/live-open-chat.ts`)

use std::sync::{Arc, Mutex};

/// Listener notified when the open chat changes.
pub type OpenChatListener = Arc<dyn Fn() + Send + Sync>;

/// The chat currently on screen in the main window, as Aiden Live sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveOpenChatSnapshot {
    /// Chat id.
    pub chat_id: String,
    /// Chat title.
    pub title: String,
    /// Workspace id.
    pub workspace_id: Option<String>,
    /// True while this pane's turn is starting or streaming.
    pub busy: bool,
    /// The pane's current generation stream.
    pub stream_id: Option<String>,
}

/// Newest mounted pane wins; an unmount falls back to the newest still mounted.
#[derive(Default)]
pub struct LiveOpenChatStore {
    snapshot: Option<LiveOpenChatSnapshot>,
    latest: Arc<Mutex<Option<LiveOpenChatSnapshot>>>,
    panes: Vec<(u64, LiveOpenChatSnapshot)>,
    listeners: Vec<(usize, OpenChatListener)>,
    next_listener: usize,
}

impl LiveOpenChatStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes for one pane. A pane's first publish puts it on top.
    pub fn publish(&mut self, owner: u64, snapshot: LiveOpenChatSnapshot) {
        if let Some((_, existing)) = self.panes.iter_mut().find(|(id, _)| *id == owner) {
            *existing = snapshot;
        } else {
            self.panes.push((owner, snapshot));
        }
        self.refresh();
    }

    /// Forgets one pane; the newest pane still mounted takes over.
    pub fn clear(&mut self, owner: u64) {
        let before = self.panes.len();
        self.panes.retain(|(id, _)| *id != owner);
        if self.panes.len() == before {
            return;
        }
        self.refresh();
    }

    /// The newest pane's snapshot.
    pub fn get(&self) -> Option<&LiveOpenChatSnapshot> {
        self.snapshot.as_ref()
    }

    /// Adds a listener; returns its id for [`Self::unsubscribe`].
    pub fn subscribe(&mut self, listener: OpenChatListener) -> usize {
        self.next_listener += 1;
        let id = self.next_listener;
        self.listeners.push((id, listener));
        id
    }

    /// Removes a listener by id.
    pub fn unsubscribe(&mut self, id: usize) {
        self.listeners.retain(|(listener_id, _)| *listener_id != id);
    }

    /// Lock-independent handle to the latest published snapshot (safe to read inside listeners).
    pub fn latest_handle(&self) -> Arc<Mutex<Option<LiveOpenChatSnapshot>>> {
        Arc::clone(&self.latest)
    }

    fn refresh(&mut self) {
        let top = self.panes.last().map(|(_, snapshot)| snapshot.clone());
        if self.snapshot == top {
            return;
        }
        self.snapshot = top.clone();
        *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = top;
        let listeners: Vec<OpenChatListener> = self.listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in listeners {
            listener();
        }
    }
}
