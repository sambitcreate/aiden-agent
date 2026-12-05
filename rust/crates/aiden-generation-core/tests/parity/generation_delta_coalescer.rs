//! port-of: main/services/generation-delta-coalescer.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_generation_core::coalescer::{
    CoalescerOptions, DeltaRecipient, DeltaSendError, DeltaTimers, GenerationDeltaCoalescer, TimerHandle,
};
use aiden_json::{Value, json};

#[derive(Default)]
struct Recipient {
    destroyed: AtomicBool,
    sent: Mutex<Vec<(String, Value)>>,
}

impl DeltaRecipient for Recipient {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn send(&self, channel: &str, payload: &Value) -> Result<(), DeltaSendError> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload.clone()));
        Ok(())
    }
}

#[derive(Default)]
struct Timers {
    next: u64,
    armed: Arc<Mutex<BTreeMap<u64, String>>>,
}

impl DeltaTimers for Timers {
    fn set_timer(&mut self, stream_id: &str, _ms: f64) -> TimerHandle {
        self.next += 1;
        self.armed.lock().unwrap().insert(self.next, stream_id.to_owned());
        TimerHandle(self.next)
    }
    fn clear_timer(&mut self, handle: TimerHandle) {
        self.armed.lock().unwrap().remove(&handle.0);
    }
}

struct Harness {
    coalescer: GenerationDeltaCoalescer,
    recipient: Arc<Recipient>,
    as_dyn: Arc<dyn DeltaRecipient>,
    armed: Arc<Mutex<BTreeMap<u64, String>>>,
}

impl Harness {
    fn new(max_buffered_chars: Option<usize>) -> Self {
        let timers = Timers::default();
        let armed = Arc::clone(&timers.armed);
        let options = CoalescerOptions {
            window_ms: 16.0,
            max_buffered_chars: max_buffered_chars.unwrap_or(CoalescerOptions::default().max_buffered_chars),
        };
        let recipient = Arc::new(Recipient::default());
        let as_dyn: Arc<dyn DeltaRecipient> = recipient.clone();
        Self { coalescer: GenerationDeltaCoalescer::new(options, Box::new(timers)), recipient, as_dyn, armed }
    }

    fn push(&mut self, stream: &str, channel: &str, payload: Value) -> bool {
        self.coalescer.push(stream, channel, &payload, &self.as_dyn)
    }

    fn fire_timers(&mut self) {
        let due: Vec<String> = std::mem::take(&mut *self.armed.lock().unwrap()).into_values().collect();
        for stream in due {
            self.coalescer.timer_fired(&stream);
        }
    }

    fn pending_timers(&self) -> usize {
        self.armed.lock().unwrap().len()
    }

    fn sent(&self) -> Vec<(String, Value)> {
        self.recipient.sent.lock().unwrap().clone()
    }

    /// Rebuild the text and reasoning a renderer would have accumulated.
    fn accumulate(&self) -> (String, String) {
        let mut text = String::new();
        let mut reasoning = String::new();
        for (channel, payload) in self.sent() {
            let delta = payload.get("delta").and_then(Value::as_str).unwrap_or("").to_owned();
            match channel.as_str() {
                "chat:delta" => text.push_str(&delta),
                "chat:reasoning-delta" => reasoning.push_str(&delta),
                _ => {}
            }
        }
        (text, reasoning)
    }
}

/// ts: a 2,000-token stream reaches the renderer intact in far fewer messages
#[test]
fn a_2_000_token_stream_reaches_the_renderer_intact_in_far_fewer_messages() {
    let mut h = Harness::new(None);
    let tokens: Vec<String> = (0..2_000).map(|index| format!("t{index} ")).collect();
    // About 200 tokens/s: ~3 per 16 ms window.
    for (index, token) in tokens.iter().enumerate() {
        assert!(h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": token })));
        if index % 3 == 2 {
            h.fire_timers();
        }
    }
    h.coalescer.flush("s1");
    assert_eq!(h.accumulate().0, tokens.concat());
    let sent = h.sent();
    assert!(sent.len() <= tokens.len().div_ceil(3) + 1, "sent {} messages", sent.len());
    assert!(sent.iter().all(|(_, payload)| payload.get("streamId").and_then(Value::as_str) == Some("s1")));
}

/// ts: interleaved reasoning and text keep their relative order
#[test]
fn interleaved_reasoning_and_text_keep_their_relative_order() {
    let mut h = Harness::new(None);
    let events = [
        ("chat:reasoning-delta", "plan "),
        ("chat:reasoning-delta", "first"),
        ("chat:delta", "Hello"),
        ("chat:delta", " world"),
        ("chat:reasoning-delta", " then"),
    ];
    for (channel, delta) in events {
        h.push("s1", channel, json!({ "streamId": "s1", "delta": delta }));
    }
    h.fire_timers();
    let sent: Vec<(String, String)> = h
        .sent()
        .into_iter()
        .map(|(channel, payload)| (channel, payload.get("delta").and_then(Value::as_str).unwrap().to_owned()))
        .collect();
    assert_eq!(
        sent,
        vec![
            ("chat:reasoning-delta".to_owned(), "plan first".to_owned()),
            ("chat:delta".to_owned(), "Hello world".to_owned()),
            ("chat:reasoning-delta".to_owned(), " then".to_owned()),
        ]
    );
}

/// ts: resets and non-delta notifications are not buffered and flush must precede them
#[test]
fn resets_and_non_delta_notifications_are_not_buffered_and_flush_must_precede_them() {
    let mut h = Harness::new(None);
    h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": "partial" }));
    assert!(!h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": "", "reset": true })));
    assert!(!h.push("s1", "chat:done", json!({ "streamId": "s1", "content": "x" })));
    // The caller's contract: flush, then send the pass-through notification.
    h.coalescer.flush("s1");
    assert_eq!(h.accumulate(), ("partial".to_owned(), String::new()));
    assert_eq!(h.pending_timers(), 0);
}

/// ts: a large burst flushes immediately without waiting for the window
#[test]
fn a_large_burst_flushes_immediately_without_waiting_for_the_window() {
    let mut h = Harness::new(Some(10));
    h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": "12345" }));
    assert_eq!(h.sent().len(), 0);
    h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": "67890" }));
    assert_eq!(h.accumulate().0, "1234567890");
    assert!(!h.coalescer.has_pending("s1"));
}

/// ts: streams are isolated and a destroyed document receives nothing
#[test]
fn streams_are_isolated_and_a_destroyed_document_receives_nothing() {
    let mut h = Harness::new(None);
    h.push("a", "chat:delta", json!({ "streamId": "a", "delta": "A" }));
    h.push("b", "chat:delta", json!({ "streamId": "b", "delta": "B" }));
    h.coalescer.flush("a");
    let payloads: Vec<Value> = h.sent().into_iter().map(|(_, payload)| payload).collect();
    assert_eq!(payloads, vec![json!({ "streamId": "a", "delta": "A" })]);
    h.recipient.destroyed.store(true, Ordering::SeqCst);
    h.fire_timers();
    assert_eq!(h.sent().len(), 1);
}

/// ts: discard drops buffered deltas
#[test]
fn discard_drops_buffered_deltas() {
    let mut h = Harness::new(None);
    h.push("s1", "chat:delta", json!({ "streamId": "s1", "delta": "gone" }));
    h.coalescer.discard("s1");
    h.fire_timers();
    h.coalescer.flush("s1");
    assert_eq!(h.sent().len(), 0);
}
