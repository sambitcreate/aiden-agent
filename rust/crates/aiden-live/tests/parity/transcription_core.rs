//! port-of: main/services/gemini-live-transcription-core.test.ts

use aiden_json::Value;
use aiden_live::gemini_live::transcription_core::{
    ClosableLiveSession, FinalizationObservation, GeminiLiveFinalizationGate, GeminiLiveServerMessageLike,
    GeminiLiveTranscriptAccumulator, GeminiLiveTranscriptSnapshot, bind_owner_invalidation, decode_pcm16_chunk,
    wait_for_live_startup,
};

fn interim(text: &str) -> GeminiLiveServerMessageLike {
    GeminiLiveServerMessageLike { interim_input_transcription: Some(text.to_owned()), ..Default::default() }
}

fn input(text: &str) -> GeminiLiveServerMessageLike {
    GeminiLiveServerMessageLike { input_transcription: Some(text.to_owned()), ..Default::default() }
}

/// ts: live transcript keeps finalized text stable while interim text is replaced
#[test]
fn live_transcript_keeps_finalized_text_stable_while_interim_text_is_replaced() {
    let mut transcript = GeminiLiveTranscriptAccumulator::new();
    let snapshot = |committed: &str, tentative: &str| GeminiLiveTranscriptSnapshot {
        committed: committed.to_owned(),
        tentative: tentative.to_owned(),
    };
    assert_eq!(transcript.consume(interim("hello wor")).snapshot, snapshot("", "hello wor"));
    assert_eq!(transcript.consume(interim("hello world")).snapshot, snapshot("", "hello world"));
    assert_eq!(transcript.consume(input("Hello world.")).snapshot, snapshot("Hello world.", ""));
    transcript.consume(input("Next sentence."));
    assert_eq!(transcript.full_text(), "Hello world. Next sentence.");
}

/// ts: live transcript preserves repeated and prefix-matching finalized utterances
#[test]
fn live_transcript_preserves_repeated_and_prefix_matching_finalized_utterances() {
    let mut transcript = GeminiLiveTranscriptAccumulator::new();
    transcript.consume(input("yes"));
    transcript.consume(input("yes"));
    transcript.consume(input("I"));
    transcript.consume(input("I agree"));
    assert_eq!(transcript.full_text(), "yes yes I I agree");
}

/// ts: live transcript retains latest usage metadata
#[test]
fn live_transcript_retains_latest_usage_metadata() {
    let mut transcript = GeminiLiveTranscriptAccumulator::new();
    let usage = Value::from(serde_json::json!({ "promptTokenCount": 12, "responseTokenCount": 3 }));
    transcript.consume(GeminiLiveServerMessageLike {
        usage_metadata: Some(usage.clone()),
        turn_complete: true,
        ..Default::default()
    });
    assert_eq!(transcript.usage, Some(usage));
}

/// ts: finalization waits for completion and postpones for delayed transcript updates
#[test]
fn finalization_waits_for_completion_and_postpones_for_delayed_transcript_updates() {
    let mut gate = GeminiLiveFinalizationGate::default();
    assert!(!gate.observe(FinalizationObservation { changed: true, finalized: false, turn_complete: false }));
    assert!(gate.observe(FinalizationObservation { changed: false, finalized: false, turn_complete: true }));
    assert!(gate.observe(FinalizationObservation { changed: true, finalized: true, turn_complete: false }));
    assert!(gate.observe(FinalizationObservation { changed: true, finalized: false, turn_complete: false }));
}

/// ts: finalization accepts the documented final-only server sequence
#[test]
fn finalization_accepts_the_documented_final_only_server_sequence() {
    let mut gate = GeminiLiveFinalizationGate::default();
    assert!(gate.observe(FinalizationObservation { changed: true, finalized: true, turn_complete: false }));
}

#[derive(Debug)]
struct Session {
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl ClosableLiveSession for Session {
    fn close(&mut self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// ts: Live startup rejects pre-session failures instead of waiting indefinitely
#[tokio::test]
async fn live_startup_rejects_pre_session_failures_instead_of_waiting_indefinitely() {
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let closed_clone = std::sync::Arc::clone(&closed);
    let connection = async move { std::future::pending::<Session>().await };
    let failure = async { Err::<Session, String>("offline".to_owned()) };
    let result = wait_for_live_startup(connection, failure, 1_000).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("offline"));
    let _ = closed_clone;
}

/// ts: Live startup times out missing setup and closes a session that resolves late
#[tokio::test]
async fn live_startup_times_out_missing_setup_and_closes_a_session_that_resolves_late() {
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let closed_clone = std::sync::Arc::clone(&closed);
    let (tx, rx) = tokio::sync::oneshot::channel::<Session>();
    let connection = async move { rx.await.unwrap_or_else(|_| panic!("late")) };
    let never = async { std::future::pending::<Result<Session, String>>().await };
    let result = wait_for_live_startup(connection, never, 5).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("timed out while connecting"));
    let _ = tx.send(Session { closed: std::sync::Arc::clone(&closed_clone) });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(closed.load(std::sync::atomic::Ordering::SeqCst));
}

/// ts: owner invalidation can synchronously cancel a newly connected published session
#[test]
fn owner_invalidation_can_synchronously_cancel_a_newly_connected_published_session() {
    use aiden_live::gemini_live::transcription_core::{InvalidatableOwner, SharedBindingRecord};
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Owner<'a> {
        published: &'a AtomicBool,
        cancelled: std::sync::Arc<AtomicBool>,
    }
    impl InvalidatableOwner for Owner<'_> {
        fn is_destroyed(&self) -> bool {
            true
        }
        fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
            assert!(self.published.load(Ordering::SeqCst), "session must be discoverable before subscribing");
            listener();
            assert!(self.cancelled.load(Ordering::SeqCst), "invalidation must cancel synchronously");
            Box::new(|| {})
        }
    }
    let published = AtomicBool::new(false);
    let cancelled = std::sync::Arc::new(AtomicBool::new(false));
    let cancel = std::sync::Arc::clone(&cancelled);
    let record = SharedBindingRecord::default();
    let settled = std::sync::Arc::clone(&record);
    let bound = bind_owner_invalidation(
        &record,
        &Owner { published: &published, cancelled: std::sync::Arc::clone(&cancelled) },
        || published.store(true, Ordering::SeqCst),
        move || {
            settled.lock().unwrap().settled = true;
            cancel.store(true, Ordering::SeqCst);
        },
    );
    assert!(!bound);
    assert!(cancelled.load(Ordering::SeqCst));
}

/// ts: PCM chunks must be bounded valid base64 with whole 16-bit samples
#[test]
fn pcm_chunks_must_be_bounded_valid_base64_with_whole_16_bit_samples() {
    let encoded = aiden_live::b64::encode(&[0, 1, 2, 3]);
    assert_eq!(decode_pcm16_chunk(Some(&encoded), 64 * 1024).unwrap(), vec![0, 1, 2, 3]);
    assert!(decode_pcm16_chunk(Some("%%%"), 64 * 1024).unwrap_err().contains("valid base64"));
    assert!(decode_pcm16_chunk(Some(&aiden_live::b64::encode(&[1])), 64 * 1024).unwrap_err().contains("16-bit"));
    let big = aiden_live::b64::encode(&[0u8; 10]);
    let error = decode_pcm16_chunk(Some(&big), 8).unwrap_err();
    assert!(error.contains("too large") || error.contains("size limit"), "{error}");
}
