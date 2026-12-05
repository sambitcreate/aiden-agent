//! `main/services/generation-delta-coalescer.ts`: coalesces a window's streamed text and
//! reasoning deltas into one message per short window instead of one per provider token.
//!
//! Ordering is preserved exactly: consecutive deltas on the same channel merge, a channel switch
//! starts a new entry, and any other notification for the stream must call
//! [`GenerationDeltaCoalescer::flush`] first. Reset deltas and payloads carrying anything beyond
//! `{ streamId, delta }` are never buffered. The coalescer is sans-IO: it asks a
//! [`DeltaTimers`] port for a timer and the owner calls
//! [`GenerationDeltaCoalescer::timer_fired`] when it elapses.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_json::{JsString, Object, Value};

use crate::channels::{CHAT_DELTA, CHAT_REASONING_DELTA};

/// `DEFAULT_DELTA_COALESCE_WINDOW_MS`.
pub const DEFAULT_DELTA_COALESCE_WINDOW_MS: f64 = 16.0;
/// `DEFAULT_DELTA_COALESCE_MAX_CHARS`.
pub const DEFAULT_DELTA_COALESCE_MAX_CHARS: usize = 16_384;

/// A window's document that receives notifications.
pub trait DeltaRecipient: Send + Sync {
    /// Whether the document is gone.
    fn is_destroyed(&self) -> bool;
    /// Sends one notification; an error means the document was torn down mid-send.
    fn send(&self, channel: &str, payload: &Value) -> Result<(), DeltaSendError>;
}

/// A send to a torn-down document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the recipient document is gone")]
pub struct DeltaSendError;

/// A timer handle the [`DeltaTimers`] port hands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimerHandle(pub u64);

/// The timer port: `setTimer` / `clearTimer`.
pub trait DeltaTimers: Send {
    /// Arms a timer that, when it elapses, must call `timer_fired(stream_id)`.
    fn set_timer(&mut self, stream_id: &str, ms: f64) -> TimerHandle;
    /// Disarms a timer so it never fires.
    fn clear_timer(&mut self, handle: TimerHandle);
}

/// `GenerationDeltaCoalescerOptions` without the timer functions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoalescerOptions {
    /// Longest a buffered delta waits before delivery.
    pub window_ms: f64,
    /// Buffered UTF-16 units that force an immediate flush.
    pub max_buffered_chars: usize,
}

impl Default for CoalescerOptions {
    fn default() -> Self {
        Self { window_ms: DEFAULT_DELTA_COALESCE_WINDOW_MS, max_buffered_chars: DEFAULT_DELTA_COALESCE_MAX_CHARS }
    }
}

struct PendingEntry {
    channel: &'static str,
    /// UTF-16 units, so a surrogate pair split across two provider deltas joins back up.
    delta: Vec<u16>,
}

struct PendingStream {
    recipient: Arc<dyn DeltaRecipient>,
    entries: Vec<PendingEntry>,
    chars: usize,
    timer: Option<TimerHandle>,
}

/// `GenerationDeltaCoalescer`.
pub struct GenerationDeltaCoalescer {
    pending: HashMap<String, PendingStream>,
    options: CoalescerOptions,
    timers: Box<dyn DeltaTimers>,
}

impl std::fmt::Debug for GenerationDeltaCoalescer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationDeltaCoalescer")
            .field("pending", &self.pending.len())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

fn coalesced_channel(channel: &str) -> Option<&'static str> {
    match channel {
        CHAT_DELTA => Some(CHAT_DELTA),
        CHAT_REASONING_DELTA => Some(CHAT_REASONING_DELTA),
        _ => None,
    }
}

/// Only plain `{ streamId, delta }` payloads merge; resets and extras pass through.
fn plain_delta<'a>(stream_id: &str, payload: &'a Value) -> Option<&'a JsString> {
    let record = payload.as_object()?;
    if record.get("streamId").and_then(Value::as_str) != Some(stream_id) {
        return None;
    }
    let delta = record.get("delta").and_then(Value::as_js_string)?;
    record.keys().all(|key| key == "streamId" || key == "delta").then_some(delta)
}

impl GenerationDeltaCoalescer {
    /// A coalescer with `options` and a timer port.
    pub fn new(options: CoalescerOptions, timers: Box<dyn DeltaTimers>) -> Self {
        Self { pending: HashMap::new(), options, timers }
    }

    /// `push`: buffers a delta for `recipient`. Returns `false` when the notification must be
    /// sent directly (after [`Self::flush`]) because it is not a mergeable delta.
    pub fn push(
        &mut self,
        stream_id: &str,
        channel: &str,
        payload: &Value,
        recipient: &Arc<dyn DeltaRecipient>,
    ) -> bool {
        let Some(channel) = coalesced_channel(channel) else { return false };
        let Some(delta) = plain_delta(stream_id, payload) else { return false };
        if self.pending.get(stream_id).is_some_and(|stream| !Arc::ptr_eq(&stream.recipient, recipient)) {
            self.flush(stream_id);
        }
        let stream = self.pending.entry(stream_id.to_owned()).or_insert_with(|| PendingStream {
            recipient: Arc::clone(recipient),
            entries: Vec::new(),
            chars: 0,
            timer: None,
        });
        let units = delta.to_utf16();
        stream.chars += units.len();
        match stream.entries.last_mut() {
            Some(last) if last.channel == channel => last.delta.extend(units),
            _ => stream.entries.push(PendingEntry { channel, delta: units }),
        }
        if stream.chars >= self.options.max_buffered_chars {
            self.flush(stream_id);
        } else if stream.timer.is_none() {
            stream.timer = Some(self.timers.set_timer(stream_id, self.options.window_ms));
        }
        true
    }

    /// The armed timer for `stream_id` elapsed.
    pub fn timer_fired(&mut self, stream_id: &str) {
        if let Some(stream) = self.pending.get_mut(stream_id) {
            stream.timer = None;
        }
        self.flush(stream_id);
    }

    /// `flush`: delivers every buffered delta for the stream, in arrival order.
    pub fn flush(&mut self, stream_id: &str) {
        let Some(stream) = self.pending.remove(stream_id) else { return };
        if let Some(timer) = stream.timer {
            self.timers.clear_timer(timer);
        }
        if stream.recipient.is_destroyed() {
            return;
        }
        for entry in stream.entries.iter().filter(|entry| !entry.delta.is_empty()) {
            let mut payload = Object::new();
            payload.insert("streamId", Value::from(stream_id));
            payload.insert("delta", Value::String(JsString::from_utf16(&entry.delta)));
            // A document torn down mid-flush drops the rest, as a direct send would.
            if stream.recipient.send(entry.channel, &Value::Object(payload)).is_err() {
                return;
            }
        }
    }

    /// `discard`: drops buffered deltas without delivering them.
    pub fn discard(&mut self, stream_id: &str) {
        if let Some(stream) = self.pending.remove(stream_id)
            && let Some(timer) = stream.timer
        {
            self.timers.clear_timer(timer);
        }
    }

    /// `hasPending`.
    pub fn has_pending(&self, stream_id: &str) -> bool {
        self.pending.contains_key(stream_id)
    }
}
