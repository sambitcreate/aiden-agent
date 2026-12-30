//! The short wait of live text and activity before they become a frame, and what one phone may leave
//! unread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::live_projection::coalescer::{HeldUpdate, Hold};
use aiden_json::{Value, json};

use super::{Audience, BotLiveProjector};

/// `MAX_PENDING_FRAMES`.
const MAX_PENDING_FRAMES: usize = 256;
/// `BOT_SESSION_MAX_PENDING_BYTES`: what those frames may hold before a stalled stream is closed.
pub const BOT_SESSION_MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;

/// Frames a client has not taken yet, and what they weigh together.
#[derive(Default)]
struct PendingFrames {
    frames: Vec<String>,
    bytes: usize,
}

pub(super) struct Subscriber {
    pub(super) audience: Audience,
    pending: Mutex<PendingFrames>,
    overflowed: AtomicBool,
    /// Counts the wakes, so a cursor that waits for its socket hears of each change once.
    pub(super) changes: AtomicU64,
    pub(super) wake: Arc<tokio::sync::Notify>,
}

impl Subscriber {
    pub(super) fn new(audience: Audience) -> Arc<Self> {
        Arc::new(Self {
            audience,
            pending: Mutex::default(),
            overflowed: AtomicBool::new(false),
            changes: AtomicU64::new(0),
            wake: Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub(super) fn wake(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        self.wake.notify_waiters();
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, PendingFrames> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn has_overflowed(&self) -> bool {
        self.overflowed.load(Ordering::SeqCst)
    }

    /// The frames that bring a new client to the current `seq`.
    pub(super) fn start_with(&self, frames: Vec<String>) {
        *self.pending() = PendingFrames { bytes: frames.iter().map(String::len).sum(), frames };
    }

    /// Everything that waits, for the client that reads now.
    pub(super) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending()).frames
    }

    /// Queue one frame. A client that falls too far behind loses all of them and is closed: it
    /// reconnects and gets a fresh snapshot.
    pub(super) fn push(&self, frame: String, max_bytes: usize) {
        let mut pending = self.pending();
        let bytes = pending.bytes + frame.len();
        if pending.frames.len() >= MAX_PENDING_FRAMES || bytes > max_bytes {
            self.overflowed.store(true, Ordering::SeqCst);
            *pending = PendingFrames::default();
        } else {
            pending.frames.push(frame);
            pending.bytes = bytes;
        }
    }
}

impl BotLiveProjector {
    /// Send the text and activity that are held, or only what `window` still holds.
    pub(super) fn send_updates(&self, window: Option<u64>) {
        let _emit = self.emit();
        let held = {
            let mut inner = self.lock();
            match window {
                Some(window) => inner.updates.take_due(window),
                None => inner.updates.take(),
            }
        };
        self.frame_updates(held);
    }

    /// Act on what the coalescer answered; the caller holds `emit`.
    pub(super) fn after_hold(self: &Arc<Self>, hold: Hold) {
        match hold {
            Hold::Send => {
                let held = self.lock().updates.take();
                self.frame_updates(held);
            }
            Hold::Held => {}
            Hold::Wait { window, after } => {
                let projector = Arc::downgrade(self);
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    if let Some(projector) = projector.upgrade() {
                        projector.send_updates(Some(window));
                    }
                });
            }
        }
    }

    /// Frame held updates; one that says what phones already have needs no `seq`. The caller holds
    /// `emit`.
    pub(super) fn frame_updates(&self, held: Vec<HeldUpdate<Option<String>, Option<Value>>>) {
        for update in held {
            let mut inner = self.lock();
            match update {
                _ if inner.closed => return,
                HeldUpdate::Partial(partial) if partial == inner.partial => {}
                HeldUpdate::Partial(partial) => {
                    inner.partial.clone_from(&partial);
                    drop(inner);
                    // Always explicit: an empty text clears the partial, so a client never has to
                    // guess whether an appended entry replaced it.
                    self.number("partial", json!({ "text": partial.unwrap_or_default() }), None);
                }
                HeldUpdate::Activity(activity) if activity == inner.activity => {}
                HeldUpdate::Activity(activity) => {
                    inner.activity.clone_from(&activity);
                    drop(inner);
                    self.number("activity", json!({ "activity": activity.unwrap_or(Value::Null) }), None);
                }
            }
        }
    }
}
