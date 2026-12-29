//! Per-frame feedback store (`renderer/design/app-frame-feedback.ts`, Phase 4b/5c).
//!
//! Tracks one error per frame with precedence (`server` > `load` > `page`), clear windows,
//! repeat-error throttling (S327), updated marks, counted save signals, page-action write
//! suppression windows (M1), and session-scoped static file save timestamps (H7).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use aiden_design_core::app_frame_errors::{
    AppFrameErrorLimits, DesignAppFrameError, DesignAppFrameErrorAt, PageErrorKind,
};

/// A page error clears this long after the next `ready` or `hmr` (S156).
pub const PAGE_ERROR_CLEAR_MS: u64 = 500;

/// S327: repeat page errors update the entry immediately but notify listeners at most this often.
pub const PAGE_ERROR_REPEAT_MS: u64 = 250;

/// Per-frame feedback snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameFeedback {
    /// Active error for this frame, if any.
    pub error: Option<DesignAppFrameError>,
    /// Whether the user hid the error card via "Show page".
    pub error_hidden: bool,
    /// Whether the frame has an unseen save-update mark.
    pub updated: bool,
    /// Clock timestamp of the last counted `hmr`, reload `ready`, or `settled { changed }`.
    pub last_signal_at: Option<f64>,
    /// Wall-clock epoch ms of the last counted update mark (for Ready for Dev staleness).
    pub last_changed_epoch_ms: Option<i64>,
    /// Signal timestamp used by the last counted save (S176).
    pub last_counted_at: Option<f64>,
    /// Clock timestamp when the frame last reported an error (S170).
    pub last_error_at: Option<f64>,
}

/// Signal kind reported by a frame's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameSignalKind {
    /// Hot module replacement update.
    Hmr,
    /// Page load ready.
    Ready,
    /// Bridge settled reply after `expect-update`.
    Settled,
}

/// Opaque id for a store change subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FeedbackListenerId(u64);

/// Opaque id for a counted-signal subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SignalListenerId(u64);

/// Opaque handle for an active page-action write suppression window (5c round 1, M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageActionWriteId {
    id: u64,
}

#[derive(Debug, Clone)]
struct ClearTimer {
    deadline_ms: u64,
    kept_error: DesignAppFrameError,
}

#[derive(Debug, Clone, Copy)]
struct PageActionWindow {
    id: u64,
    from: f64,
    until: f64,
}

type ChangeListener = Rc<dyn Fn()>;
type SignalListener = Rc<dyn Fn(&str, f64)>;

fn error_rank(error: Option<&DesignAppFrameError>) -> u8 {
    match error {
        None => 0,
        Some(DesignAppFrameError::Page { .. }) => 1,
        Some(DesignAppFrameError::Load { .. }) => 2,
        Some(DesignAppFrameError::Server { .. }) => 3,
    }
}

fn write_key(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}")
}

fn file_save_key(workspace_id: &str, file_path: &str) -> String {
    format!("{workspace_id}\0{file_path}")
}

/// Stateful per-frame feedback store with deterministic timers.
#[derive(Default)]
pub struct FrameFeedbackStore {
    timer_ms: u64,
    next_id: u64,
    entries: HashMap<String, FrameFeedback>,
    clears: HashMap<String, ClearTimer>,
    repeat_tell_deadline: Option<u64>,
    listeners: BTreeMap<u64, ChangeListener>,
    signal_listeners: BTreeMap<u64, SignalListener>,
    with_errors: BTreeSet<String>,
    with_cards: BTreeSet<String>,
    page_action_writes: HashMap<String, Vec<PageActionWindow>>,
    write_id_keys: HashMap<u64, String>,
    file_saved_at: HashMap<String, i64>,
    changes: u64,
}

impl FrameFeedbackStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    /// How often what the frames show changed. A host that saw another number repaints.
    #[must_use]
    pub fn changes(&self) -> u64 {
        self.changes
    }

    fn emit(&mut self) {
        self.changes += 1;
        let mut ids = BTreeSet::new();
        let mut cards = BTreeSet::new();
        for (frame_id, entry) in &self.entries {
            if entry.error.is_some() {
                ids.insert(frame_id.clone());
                if !entry.error_hidden {
                    cards.insert(frame_id.clone());
                }
            }
        }
        self.with_errors = ids;
        self.with_cards = cards;
        let snapshot: Vec<ChangeListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }

    fn update<F>(&mut self, frame_id: &str, repeat: bool, change: F)
    where
        F: FnOnce(&FrameFeedback) -> Option<FrameFeedback>,
    {
        let current = self.entries.get(frame_id).cloned().unwrap_or_default();
        let Some(next) = change(&current) else {
            return;
        };
        if next == current {
            return;
        }
        self.entries.insert(frame_id.to_owned(), next);
        if repeat {
            if self.repeat_tell_deadline.is_none() {
                self.repeat_tell_deadline = Some(self.timer_ms.saturating_add(PAGE_ERROR_REPEAT_MS));
            }
            return;
        }
        // Any non-repeat change notifies immediately, folding pending repeats with it.
        self.repeat_tell_deadline = None;
        self.emit();
    }

    fn cancel_clear(&mut self, frame_id: &str) -> bool {
        self.clears.remove(frame_id).is_some()
    }

    /// Reads the current feedback snapshot for `frame_id`.
    #[must_use]
    pub fn frame_feedback(&self, frame_id: &str) -> FrameFeedback {
        self.entries.get(frame_id).cloned().unwrap_or_default()
    }

    /// Frame ids currently holding any error (for minimap badges, S164).
    #[must_use]
    pub fn frames_with_errors(&self) -> &BTreeSet<String> {
        &self.with_errors
    }

    /// Frame ids whose error card is currently visible (error present and not hidden, S198).
    #[must_use]
    pub fn frames_showing_error_card(&self) -> &BTreeSet<String> {
        &self.with_cards
    }

    /// Subscribes to feedback changes (repeat errors throttled to `PAGE_ERROR_REPEAT_MS`).
    pub fn subscribe(&mut self, listener: impl Fn() + 'static) -> FeedbackListenerId {
        let id = self.alloc_id();
        self.listeners.insert(id, Rc::new(listener));
        FeedbackListenerId(id)
    }

    /// Unsubscribes a change listener.
    pub fn unsubscribe(&mut self, id: FeedbackListenerId) {
        self.listeners.remove(&id.0);
    }

    /// Subscribes to every counted frame signal (`counts: true`).
    pub fn on_frame_signal(&mut self, listener: impl Fn(&str, f64) + 'static) -> SignalListenerId {
        let id = self.alloc_id();
        self.signal_listeners.insert(id, Rc::new(listener));
        SignalListenerId(id)
    }

    /// Unsubscribes a signal listener.
    pub fn off_frame_signal(&mut self, id: SignalListenerId) {
        self.signal_listeners.remove(&id.0);
    }

    /// Records a page-originated bridge error (S156, S327).
    pub fn note_page_error(
        &mut self,
        frame_id: &str,
        kind: PageErrorKind,
        message: impl Into<String>,
        at: Option<DesignAppFrameErrorAt>,
        now: f64,
    ) {
        let replacing = self.cancel_clear(frame_id);
        let current = self.frame_feedback(frame_id);
        let repeat = match &current.error {
            None => false,
            Some(DesignAppFrameError::Page { .. }) => !replacing,
            Some(DesignAppFrameError::Load { .. } | DesignAppFrameError::Server { .. }) => true,
        };
        let message = message.into();
        self.update(frame_id, repeat, |entry| {
            let mut next = entry.clone();
            next.last_error_at = Some(now);
            match &entry.error {
                Some(DesignAppFrameError::Load { .. } | DesignAppFrameError::Server { .. }) => Some(next),
                Some(DesignAppFrameError::Page {
                    kind: prev_kind,
                    message: prev_message,
                    at: prev_at,
                    more: prev_more,
                }) if !replacing => {
                    next.error = Some(DesignAppFrameError::Page {
                        kind: *prev_kind,
                        message: prev_message.clone(),
                        at: prev_at.clone(),
                        more: prev_more.saturating_add(1).min(AppFrameErrorLimits::MORE),
                    });
                    Some(next)
                }
                _ => {
                    next.error = Some(DesignAppFrameError::Page { kind, message, at, more: 0 });
                    next.error_hidden = false;
                    Some(next)
                }
            }
        });
    }

    /// Records a load failure from main (`load-failed`).
    pub fn note_load_failed(&mut self, frame_id: &str, message: impl Into<String>, now: f64) {
        let current = self.frame_feedback(frame_id);
        if error_rank(current.error.as_ref()) > 2 {
            self.update(frame_id, false, |entry| {
                let mut next = entry.clone();
                next.last_error_at = Some(now);
                Some(next)
            });
            return;
        }
        self.cancel_clear(frame_id);
        let message = message.into();
        self.update(frame_id, false, |entry| {
            let mut next = entry.clone();
            next.error = Some(DesignAppFrameError::Load { message });
            next.error_hidden = false;
            next.last_error_at = Some(now);
            Some(next)
        });
    }

    /// Records a crashed server error (`Some(Server)`), or clears a server error (`None`).
    pub fn note_server_state(&mut self, frame_id: &str, error: Option<DesignAppFrameError>) {
        match error {
            None => {
                self.update(frame_id, false, |current| {
                    if matches!(current.error, Some(DesignAppFrameError::Server { .. })) {
                        let mut next = current.clone();
                        next.error = None;
                        next.error_hidden = false;
                        Some(next)
                    } else {
                        None
                    }
                });
            }
            Some(server_err @ DesignAppFrameError::Server { .. }) => {
                let current = self.frame_feedback(frame_id);
                if let (
                    Some(DesignAppFrameError::Server { message: cur_msg, .. }),
                    DesignAppFrameError::Server { message: new_msg, .. },
                ) = (&current.error, &server_err)
                    && cur_msg == new_msg
                {
                    return;
                }
                self.cancel_clear(frame_id);
                self.update(frame_id, false, |entry| {
                    let mut next = entry.clone();
                    next.error = Some(server_err);
                    next.error_hidden = false;
                    Some(next)
                });
            }
            Some(DesignAppFrameError::Page { .. } | DesignAppFrameError::Load { .. }) => {}
        }
    }

    /// Records `hmr`, `ready`, or `settled` from a frame's page.
    /// `counts == false` is a mount's first ready: clears errors as usual but does not record
    /// `last_signal_at` or notify signal listeners (S176).
    pub fn note_frame_signal(&mut self, frame_id: &str, signal: FrameSignalKind, now: f64, counts: bool) {
        let current = self.frame_feedback(frame_id);
        if signal == FrameSignalKind::Ready && matches!(current.error, Some(DesignAppFrameError::Load { .. })) {
            self.update(frame_id, false, |entry| {
                let mut next = entry.clone();
                next.error = None;
                next.error_hidden = false;
                Some(next)
            });
        } else if signal != FrameSignalKind::Settled
            && let Some(kept @ DesignAppFrameError::Page { .. }) = current.error
            && !self.clears.contains_key(frame_id)
        {
            let deadline_ms = self.timer_ms.saturating_add(PAGE_ERROR_CLEAR_MS);
            self.clears.insert(frame_id.to_owned(), ClearTimer { deadline_ms, kept_error: kept });
        }
        if !counts {
            return;
        }
        self.update(frame_id, false, |entry| {
            let mut next = entry.clone();
            next.last_signal_at = Some(now);
            Some(next)
        });
        let listeners: Vec<SignalListener> = self.signal_listeners.values().cloned().collect();
        for listener in listeners {
            listener(frame_id, now);
        }
    }

    /// Advances deterministic timers by `delta_ms`, firing due page-error clears and throttled notifications.
    pub fn tick(&mut self, delta_ms: u64) {
        self.timer_ms = self.timer_ms.saturating_add(delta_ms);

        let due_clears: Vec<(String, DesignAppFrameError)> = self
            .clears
            .iter()
            .filter(|(_, timer)| timer.deadline_ms <= self.timer_ms)
            .map(|(frame_id, timer)| (frame_id.clone(), timer.kept_error.clone()))
            .collect();
        for (frame_id, kept_error) in due_clears {
            self.clears.remove(&frame_id);
            self.update(&frame_id, false, |entry| {
                if entry.error.as_ref() == Some(&kept_error) {
                    let mut next = entry.clone();
                    next.error = None;
                    next.error_hidden = false;
                    Some(next)
                } else {
                    None
                }
            });
        }

        if let Some(deadline) = self.repeat_tell_deadline
            && deadline <= self.timer_ms
        {
            self.repeat_tell_deadline = None;
            self.emit();
        }
    }

    /// "Show page": hides the error card until a new error arrives.
    pub fn hide_frame_error(&mut self, frame_id: &str) {
        self.update(frame_id, false, |current| {
            if current.error.is_some() && !current.error_hidden {
                let mut next = current.clone();
                next.error_hidden = true;
                Some(next)
            } else {
                None
            }
        });
    }

    /// Re-shows a hidden error card.
    pub fn show_frame_error(&mut self, frame_id: &str) {
        self.update(frame_id, false, |current| {
            if current.error_hidden {
                let mut next = current.clone();
                next.error_hidden = false;
                Some(next)
            } else {
                None
            }
        });
    }

    /// Marks the frame updated by a save and records `changed_epoch_ms` (H7).
    pub fn mark_frame_updated(&mut self, frame_id: &str, changed_epoch_ms: i64) {
        self.update(frame_id, false, |current| {
            let mut next = current.clone();
            next.updated = true;
            next.last_changed_epoch_ms = Some(changed_epoch_ms);
            Some(next)
        });
    }

    /// Records the signal timestamp counted by a save (S176).
    pub fn mark_frame_counted(&mut self, frame_id: &str, at: f64) {
        self.update(frame_id, false, |current| {
            let prev = current.last_counted_at.unwrap_or(f64::NEG_INFINITY);
            let mut next = current.clone();
            next.last_counted_at = Some(prev.max(at));
            Some(next)
        });
    }

    /// Clears the updated mark once the user has seen it (or on error).
    pub fn clear_frame_updated(&mut self, frame_id: &str) {
        self.update(frame_id, false, |current| {
            if current.updated {
                let mut next = current.clone();
                next.updated = false;
                Some(next)
            } else {
                None
            }
        });
    }

    /// Records a page-action write suppression window for `(workspace_id, app_root)` (5c round 1, M1).
    pub fn note_page_action_write(
        &mut self,
        workspace_id: &str,
        app_root: &str,
        from: f64,
        until: f64,
    ) -> PageActionWriteId {
        let key = write_key(workspace_id, app_root);
        let id = self.alloc_id();
        let write_id_keys = &mut self.write_id_keys;
        let entry = self.page_action_writes.entry(key.clone()).or_default();
        entry.retain(|old| {
            let keep = old.until >= from;
            if !keep {
                write_id_keys.remove(&old.id);
            }
            keep
        });
        entry.push(PageActionWindow { id, from, until });
        write_id_keys.insert(id, key);
        PageActionWriteId { id }
    }

    /// Updates the `until` bound of an existing page-action write window.
    pub fn set_page_action_write_until(&mut self, handle: PageActionWriteId, next_until: f64) {
        let Some(key) = self.write_id_keys.get(&handle.id) else {
            return;
        };
        if let Some(windows) = self.page_action_writes.get_mut(key)
            && let Some(span) = windows.iter_mut().find(|w| w.id == handle.id)
        {
            span.until = next_until;
        }
    }

    /// Clears one page-action write window without disturbing concurrent windows on the same app.
    pub fn clear_page_action_write(&mut self, handle: PageActionWriteId) {
        let Some(key) = self.write_id_keys.remove(&handle.id) else {
            return;
        };
        if let Some(windows) = self.page_action_writes.get_mut(&key) {
            windows.retain(|w| w.id != handle.id);
            if windows.is_empty() {
                self.page_action_writes.remove(&key);
            }
        }
    }

    /// Returns whether a save at `at` falls inside any active page-action write window for `(workspace_id, app_root)`.
    #[must_use]
    pub fn page_action_wrote(&self, workspace_id: &str, app_root: &str, at: f64) -> bool {
        let key = write_key(workspace_id, app_root);
        self.page_action_writes
            .get(&key)
            .is_some_and(|windows| windows.iter().any(|span| at >= span.from && at <= span.until))
    }

    /// Records the session-scoped last-saved timestamp of a static file frame (H7).
    pub fn note_file_saved(&mut self, workspace_id: &str, file_path: &str, at: i64) {
        self.file_saved_at.insert(file_save_key(workspace_id, file_path), at);
        self.emit();
    }

    /// Reads the session-scoped last-saved epoch ms for a static file frame.
    #[must_use]
    pub fn file_last_changed_epoch_ms(&self, workspace_id: &str, file_path: Option<&str>) -> Option<i64> {
        let path = file_path.filter(|p| !p.is_empty())?;
        self.file_saved_at.get(&file_save_key(workspace_id, path)).copied()
    }

    /// Forgets a frame's feedback on route change or canvas removal (S181).
    pub fn forget_frame_feedback(&mut self, frame_id: &str) {
        self.cancel_clear(frame_id);
        if self.entries.remove(frame_id).is_some() {
            self.emit();
        }
    }

    /// Resets all entries, timers, signal listeners, write windows, and file timestamps.
    pub fn reset(&mut self) {
        self.repeat_tell_deadline = None;
        self.clears.clear();
        self.entries.clear();
        self.file_saved_at.clear();
        self.signal_listeners.clear();
        self.page_action_writes.clear();
        self.write_id_keys.clear();
        self.with_errors.clear();
        self.with_cards.clear();
        let snapshot: Vec<ChangeListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }
}
