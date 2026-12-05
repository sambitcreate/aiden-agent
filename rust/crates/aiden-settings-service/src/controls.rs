//! The controls broadcast: the Appearance choices the composer and transcript read (busy send
//! mode, context usage, work details and their collapse timing, tool activity, chat width),
//! published whenever the effective appearance changes, previews included.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_theme::{AppearanceConfig, BusySend, ChatWidth, CollapseTiming, WorkDetails};

/// What the composer and transcript need from Appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlsSnapshot {
    pub busy_send_behavior: BusySend,
    pub show_composer_context_usage: bool,
    pub work_details: WorkDetails,
    pub work_details_collapse_timing: CollapseTiming,
    /// `showsBotToolActivity`: unset reads as off where there are no Bots (v0.1).
    pub show_tool_activity: bool,
    pub chat_width: ChatWidth,
}

impl ControlsSnapshot {
    /// The snapshot of `config`.
    #[must_use]
    pub fn from_appearance(config: &AppearanceConfig) -> Self {
        Self {
            busy_send_behavior: config.busy_send_behavior,
            show_composer_context_usage: config.show_composer_context_usage,
            work_details: config.work_details,
            work_details_collapse_timing: config.work_details_collapse_timing,
            show_tool_activity: config.show_tool_activity.unwrap_or(false),
            chat_width: config.chat_width,
        }
    }
}

type Listener = Box<dyn Fn(&ControlsSnapshot) + Send + Sync>;

/// Fan-out of [`ControlsSnapshot`]s; a repeated snapshot is not re-sent.
#[derive(Clone, Default)]
pub struct ControlsBroadcast {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    last: Option<ControlsSnapshot>,
    listeners: Vec<(u64, Listener)>,
    next_id: u64,
}

impl std::fmt::Debug for ControlsBroadcast {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlsBroadcast").finish_non_exhaustive()
    }
}

impl ControlsBroadcast {
    /// Subscribes; the latest snapshot (when any) is delivered at once.
    pub fn subscribe(&self, listener: impl Fn(&ControlsSnapshot) + Send + Sync + 'static) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(last) = inner.last {
            listener(&last);
        }
        inner.next_id += 1;
        let id = inner.next_id;
        inner.listeners.push((id, Box::new(listener)));
        id
    }

    /// Unsubscribes `id`.
    pub fn unsubscribe(&self, id: u64) {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).listeners.retain(|(i, _)| *i != id);
    }

    /// Publishes `snapshot` when it differs from the last one. Returns whether it was sent.
    pub fn publish(&self, snapshot: ControlsSnapshot) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.last == Some(snapshot) {
            return false;
        }
        inner.last = Some(snapshot);
        for (_, listener) in &inner.listeners {
            listener(&snapshot);
        }
        true
    }

    /// The last published snapshot.
    #[must_use]
    pub fn last(&self) -> Option<ControlsSnapshot> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).last
    }
}
