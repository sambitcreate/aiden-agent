//! port-of: main/services/bot-runtime/active-transcript-watch.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::active_transcript_watch::{
    ActiveContextReader, ActiveConversationView, ActiveTranscript, watch_active_conversation,
};
use aiden_bot_runtime::durable_harness::{
    ActiveContext, DurableAgentConfig, DurableConversation, DurableError, DurableHarness, DurableHarnessOptions,
    DurableModelProvider, DurableModelRequest, DurableRegistry, EntryRecord, SqliteDurableStorage,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_pi_ai::types::{AssistantMessage, StopReason, Usage};
use serde_json::{Value, json};
use tokio::sync::Notify;

const NOTE: &str = "aiden.test.note";

struct NoopModels;
impl DurableModelProvider for NoopModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        Box::pin(async {
            Ok(AssistantMessage {
                content: Vec::new(),
                api: "faux".to_owned(),
                provider: "faux".to_owned(),
                model: "faux".to_owned(),
                response_model: None,
                response_id: None,
                provider_thinking_level: None,
                thinking_level: None,
                diagnostics: None,
                usage: Usage::default(),
                stop_reason: StopReason::Stop,
                deferred: None,
                error_message: None,
                raw_stop_reason: None,
                end_turn: None,
                timestamp: 0.0,
                duration_ms: None,
            })
        })
    }
}

fn open_conversation() -> (DurableHarness, DurableConversation) {
    let storage = SqliteDurableStorage::open_memory().unwrap();
    let harness =
        DurableHarness::open(storage, DurableHarnessOptions::new(Arc::new(NoopModels), DurableRegistry::new()));
    let conv = harness.root(DurableAgentConfig::default()).unwrap();
    (harness, conv)
}

fn append_notes(conv: &DurableConversation, from: usize, count: usize) {
    let batch = (from..from + count).map(|n| (NOTE.to_owned(), Some(json!({ "n": n })), Vec::new())).collect();
    conv.append_entries(batch).unwrap();
}

fn ids(entries: &[EntryRecord]) -> Vec<u64> {
    entries.iter().map(|e| e.id).collect()
}

fn active_ids(conv: &DurableConversation) -> Vec<u64> {
    ids(&conv.context(None).unwrap().entries)
}

fn notes(entries: &[EntryRecord]) -> Vec<usize> {
    entries
        .iter()
        .filter(|e| e.kind == NOTE)
        .filter_map(|e| e.data.as_ref()?.get("n").and_then(Value::as_u64).map(|n| n as usize))
        .collect()
}

/// ts: a watch on a long Bot conversation shows the whole active transcript, not Pi's 50-entry window
#[tokio::test]
async fn a_watch_on_a_long_bot_conversation_shows_the_whole_active_transcript_not_pis_50_entry_window() {
    let (harness, conv) = open_conversation();
    append_notes(&conv, 0, 150);
    let raw = conv.watch().unwrap();
    let windowed = raw.value().entries.len();
    raw.stop().await;
    assert!(windowed < 150, "Pi's frame holds {windowed} entries");

    let watch = watch_active_conversation(conv.clone()).await.unwrap();
    assert_eq!(ids(&watch.value().entries), active_ids(&conv));
    assert_eq!(notes(&watch.value().entries), (0..150).collect::<Vec<_>>());
    watch.stop().await;
    harness.close().await.unwrap();
}

/// ts: frames keep the whole transcript through small appends, a burst past the window, and a reset
#[tokio::test]
async fn frames_keep_the_whole_transcript_through_small_appends_a_burst_past_the_window_and_a_reset() {
    let (harness, conv) = open_conversation();
    append_notes(&conv, 0, 120);
    let watch = watch_active_conversation(conv.clone()).await.unwrap();
    let latest: Arc<Mutex<ActiveConversationView>> = Arc::new(Mutex::new(watch.value()));
    let latest_c = Arc::clone(&latest);
    watch.start(move |view| {
        let latest_c = Arc::clone(&latest_c);
        async move {
            *latest_c.lock().unwrap() = view;
        }
    });

    let wait_settled = |expected: Vec<u64>| {
        let latest = Arc::clone(&latest);
        async move {
            for _ in 0..200 {
                if ids(&latest.lock().unwrap().entries) == expected {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            panic!("timed out waiting for active transcript to settle");
        }
    };

    for n in 120..125 {
        append_notes(&conv, n, 1);
    }
    wait_settled(active_ids(&conv)).await;
    assert_eq!(notes(&latest.lock().unwrap().entries), (0..125).collect::<Vec<_>>());

    append_notes(&conv, 125, 130);
    wait_settled(active_ids(&conv)).await;
    assert_eq!(notes(&latest.lock().unwrap().entries), (0..255).collect::<Vec<_>>());

    conv.reset("Carry on from the summary.").unwrap();
    append_notes(&conv, 255, 3);
    wait_settled(active_ids(&conv)).await;
    {
        let entries = &latest.lock().unwrap().entries;
        assert_eq!(notes(entries), vec![255, 256, 257]);
        assert!(entries[0].head.is_some(), "the head marker leads the frame");
    }

    watch.stop().await;
    harness.close().await.unwrap();
}

struct GatedReader {
    conv: DurableConversation,
    gate: Arc<Notify>,
}

impl ActiveContextReader for GatedReader {
    fn read_context(
        &self,
        at: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<ActiveContext, DurableError>> + Send>> {
        let conv = self.conv.clone();
        let gate = Arc::clone(&self.gate);
        Box::pin(async move {
            gate.notified().await;
            conv.context(at)
        })
    }
}

/// ts: a frame whose read waits behind a reset still gets its own active transcript
#[tokio::test]
async fn a_frame_whose_read_waits_behind_a_reset_still_gets_its_own_active_transcript() {
    let (harness, conv) = open_conversation();
    append_notes(&conv, 0, 120);
    let raw = conv.watch().unwrap();
    let before = raw.value();
    raw.stop().await;

    let gate = Arc::new(Notify::new());
    let mut transcript = ActiveTranscript::new(Arc::new(GatedReader { conv: conv.clone(), gate: Arc::clone(&gate) }));
    let reading = tokio::spawn(async move { transcript.start(&before).await.unwrap() });
    tokio::task::yield_now().await;

    // The conversation moves on while the frame's read waits.
    conv.reset("Carry on from the summary.").unwrap();
    append_notes(&conv, 120, 2);
    gate.notify_waiters();

    let got = reading.await.unwrap();
    assert_eq!(notes(&got), (0..120).collect::<Vec<_>>());
    assert_eq!(notes(&conv.context(None).unwrap().entries), vec![120, 121]);
    harness.close().await.unwrap();
}

/// rust-only: a reader learns that the frame of what the conversation did last is still on its way
#[tokio::test]
async fn a_watch_is_behind_until_its_listener_has_dealt_with_the_newest_frame() {
    let (harness, conv) = open_conversation();
    append_notes(&conv, 0, 1);
    let watch = watch_active_conversation(conv.clone()).await.unwrap();
    let let_go = Arc::new(Notify::new());
    let held = Arc::clone(&let_go);
    watch.start(move |_| {
        let held = Arc::clone(&held);
        async move { held.notified().await }
    });
    assert!(!watch.is_behind(), "nothing happened since the first frame");
    append_notes(&conv, 1, 1);
    assert!(watch.is_behind());
    while watch.value().entries.len() < 2 {
        tokio::task::yield_now().await;
    }
    assert!(watch.is_behind(), "the listener still works on it");
    let_go.notify_one();
    while watch.is_behind() {
        tokio::task::yield_now().await;
    }
    watch.stop().await;
    harness.close().await.unwrap();
}
