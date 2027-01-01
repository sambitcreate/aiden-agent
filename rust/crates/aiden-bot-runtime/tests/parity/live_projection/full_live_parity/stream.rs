//! port-of: main/services/bot-runtime/live-projection.test.ts
//!
//! Live text in steps, and a subscriber that falls behind (v0.75.0, #1198).

use aiden_bot_runtime::live_projection::coalescer::{
    BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS, HeldUpdate, Hold, LiveUpdateCoalescer,
};

use super::*;

type Flushes = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

struct Stream {
    conversation: Arc<FakeConversation>,
    entries: Vec<EntryRecord>,
    state: Arc<Mutex<BotLiveSessionState>>,
    projection: SessionBotLiveProjection,
    /// Deliveries a slow subscriber has not made yet.
    flushes: Option<Flushes>,
}

impl Stream {
    /// A running reply to one message; `slow` keeps deliveries back until [`Self::deliver`].
    fn new(window_ms: Option<u64>, max_pending_bytes: Option<usize>, slow: bool) -> Self {
        let entries = vec![user_entry(1, "Write a poem")];
        let conversation = FakeConversation::new("conv", entries.clone(), live("", &[]));
        let state = Arc::new(Mutex::new(BotLiveSessionState::Running { submission_id: "sub_1".to_owned() }));
        let flushes: Option<Flushes> = slow.then(Flushes::default);
        let (watched, answered, kept) = (Arc::clone(&conversation), Arc::clone(&state), flushes.clone());
        let projection = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |_| {
                let conversation = Arc::clone(&watched);
                Box::pin(async move { Ok(conversation as Arc<dyn LiveConversationPort>) })
            }),
            state: Arc::new(move |_| {
                let state = answered.lock().unwrap().clone();
                Box::pin(async move { Ok(state) })
            }),
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
            approval_pending: None,
            issue_pending: None,
            now: None,
            run_starts: None,
            connect_card_status: None,
            schedule: Some(Arc::new(move |flush| match &kept {
                Some(kept) => kept.lock().unwrap().push(flush),
                None => flush(),
            })),
            max_pending: None,
            max_pending_bytes,
            coalesce_window_ms: window_ms,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: None,
            on_error: None,
        });
        Self { conversation, entries, state, projection, flushes }
    }

    async fn watch(&self) -> (Recorder, aiden_bot_runtime::live_projection::BotLiveSubscription, u64) {
        let tape = Recorder::new();
        let subscription = self.projection.subscribe("bot:a", tape.sink()).await.unwrap();
        tape.start(subscription.snapshot.clone());
        let seq = subscription.snapshot.seq;
        (tape, subscription, seq)
    }

    async fn says(&self, text: &str) {
        self.conversation.emit_frame(self.entries.clone(), live(text, &[])).await;
    }

    fn deliver(&self) -> usize {
        let due = std::mem::take(&mut *self.flushes.as_ref().unwrap().lock().unwrap());
        let count = due.len();
        due.into_iter().for_each(|flush| flush());
        count
    }
}

fn user_entry(id: u64, text: &str) -> EntryRecord {
    let message = json!({ "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 1_000 });
    entry(id, USER_ENTRY_KIND, None, vec![message])
}

fn live(text: &str, calls: &[usize]) -> HashMap<String, Value> {
    let mut content: Vec<Value> = calls
        .iter()
        .map(|n| json!({ "type": "toolCall", "id": format!("call_{n}"), "name": "read_file", "arguments": {} }))
        .collect();
    content.push(json!({ "type": "text", "text": text }));
    let generation = json!({ "attempt": 1, "message": { "content": content } });
    let mut run = json!({ "run": { "taskId": 1, "inputs": [1] } });
    if !text.is_empty() {
        run["generation"] = generation;
    }
    HashMap::from([("pi.live".to_owned(), run)])
}

/// What each event is about, with its text.
fn told(events: &[SessionBotLiveEvent]) -> Vec<String> {
    let told = events.iter().map(|event| match &event.body {
        SessionBotLiveEventBody::Partial { text } => format!("partial:{}", text.as_deref().unwrap_or("-")),
        SessionBotLiveEventBody::Activity { activity } => {
            format!("activity:{}", if activity.is_some() { "now" } else { "-" })
        }
        SessionBotLiveEventBody::Entry { .. } => "entry".to_owned(),
        SessionBotLiveEventBody::State { .. } => "state".to_owned(),
        SessionBotLiveEventBody::Snapshot { .. } => "snapshot".to_owned(),
        _ => "other".to_owned(),
    });
    told.collect()
}

fn seqs(events: &[SessionBotLiveEvent]) -> Vec<u64> {
    events.iter().map(|event| event.seq).collect()
}

/// ts: coalesces rapid partial and activity updates within one window with contiguous seq numbers
#[tokio::test(start_paused = true)]
async fn a_burst_of_text_and_activity_is_one_event_each_without_a_gap() {
    let stream = Stream::new(None, None, false);
    let (tape, subscription, first) = stream.watch().await;
    for index in 1..=20 {
        let calls: Vec<usize> = (index <= 10).then_some(index).into_iter().collect();
        stream.conversation.emit_frame(stream.entries.clone(), live(&format!("Chunk {index}"), &calls)).await;
    }
    tokio::time::sleep(Duration::from_millis(39)).await;
    assert_eq!(told(&tape.events()), Vec::<String>::new(), "nothing is sent before the window ends");

    tokio::time::sleep(Duration::from_millis(2)).await;
    let events = tape.events();
    assert_eq!(told(&events), ["partial:Chunk 20", "activity:now"]);
    assert_eq!(seqs(&events), [first + 1, first + 2]);

    // The next text opens a window of its own.
    stream.says("Chunk 21").await;
    assert_eq!(tape.events().len(), 2);
    tokio::time::sleep(Duration::from_millis(41)).await;
    assert_eq!(tape.view().unwrap().partial.as_deref(), Some("Chunk 21"));
    assert_eq!(tape.gaps(), 0);
    subscription.unsubscribe();
    stream.projection.close(None).await;
}

/// ts: flushes pending partial before lifecycle events and flushes partial clear immediately
#[tokio::test(start_paused = true)]
async fn the_end_of_a_turn_waits_for_no_window_and_loses_no_text() {
    let mut stream = Stream::new(Some(5_000), None, false);
    let (tape, subscription, first) = stream.watch().await;
    let began = tokio::time::Instant::now();
    stream.says("Draft reply...").await;
    assert!(tape.events().is_empty());

    let answer = json!({ "role": "assistant", "stopReason": "stop", "timestamp": 2_000, "content": [{ "type": "text", "text": "Final reply." }] });
    stream.entries.push(entry(2, ASSISTANT_ENTRY_KIND, None, vec![answer]));
    *stream.state.lock().unwrap() = BotLiveSessionState::Idle;
    stream.conversation.emit_frame(stream.entries.clone(), HashMap::new()).await;

    let events = tape.events();
    assert_eq!(told(&events), ["partial:Draft reply...", "activity:now", "entry", "partial:-", "state", "activity:-"]);
    assert_eq!(seqs(&events), (first + 1..=first + 6).collect::<Vec<_>>());
    assert_eq!(began.elapsed(), Duration::ZERO, "nothing waited for the window");
    assert_eq!((tape.gaps(), tape.view().unwrap().partial), (0, None));
    subscription.unsubscribe();
    stream.projection.close(None).await;
}

/// What each flush brought, for a subscriber that takes one flush as one change.
#[derive(Default)]
struct Changes(Mutex<Vec<Vec<SessionBotLiveEvent>>>);

impl SessionBotLiveSink for Changes {
    fn send(&self, event: SessionBotLiveEvent) -> Result<(), String> {
        self.send_all(vec![event], &|| false)
    }

    fn send_all(&self, events: Vec<SessionBotLiveEvent>, _closed: &dyn Fn() -> bool) -> Result<(), String> {
        self.0.lock().unwrap().push(events);
        Ok(())
    }
}

/// main's flush is a `setTimeout` that cannot run between the two (`live-projection.ts:2103, 2530-2543`);
/// here it may run on another thread at any moment, and the reply must still never stand there twice.
#[tokio::test(start_paused = true)]
async fn a_finished_reply_and_the_end_of_its_streamed_text_are_one_change() {
    let mut stream = Stream::new(Some(0), None, false);
    let changes = Arc::new(Changes::default());
    let subscription = stream.projection.subscribe("bot:a", Arc::clone(&changes) as _).await.unwrap();
    stream.says("Final reply.").await;
    let answer = json!({ "role": "assistant", "stopReason": "stop", "timestamp": 2_000, "content": [{ "type": "text", "text": "Final reply." }] });
    stream.entries.push(entry(2, ASSISTANT_ENTRY_KIND, None, vec![answer]));
    changes.0.lock().unwrap().clear();
    stream.conversation.emit_frame(stream.entries.clone(), live("", &[])).await;
    let seen: Vec<_> = changes.0.lock().unwrap().iter().map(|events| told(events)).collect();
    assert!(seen.iter().any(|change| *change == ["entry", "partial:-"]), "{seen:?}");
    subscription.unsubscribe();
    stream.projection.close(None).await;
}

/// A Stop, a new subscriber and a closed chat: held text is told before them, and never after the end.
#[tokio::test(start_paused = true)]
async fn stop_and_a_new_subscriber_get_the_held_text_and_a_closed_feed_sends_nothing() {
    let stream = Stream::new(Some(40), None, false);
    let (tape, subscription, _) = stream.watch().await;
    stream.says("One").await;
    let (_, second, _) = stream.watch().await;
    assert_eq!(second.snapshot.partial.as_deref(), Some("One"));
    assert_eq!(tape.view().unwrap().partial.as_deref(), Some("One"));

    stream.says("Two").await;
    let before = tokio::time::Instant::now();
    stream.projection.notify_stopping("bot:a");
    stream.projection.refresh_activity("bot:a").await;
    let view = tape.view().unwrap();
    assert_eq!(view.partial.as_deref(), Some("Two"));
    assert_eq!(view.activity.unwrap().phase, BotActivityPhase::Stopping);
    assert_eq!((before.elapsed(), tape.gaps()), (Duration::ZERO, 0));

    stream.says("Three").await;
    let sent = tape.events().len();
    stream.projection.close(None).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(tape.events().len(), sent);
    drop((subscription, second));
}

/// ts: slow local IPC subscriber exceeding maxPendingBytes collapses to a single fresh snapshot
#[tokio::test(start_paused = true)]
async fn a_slow_subscriber_over_its_bytes_gets_one_snapshot_and_goes_on() {
    let stream = Stream::new(Some(0), Some(2_048), true);
    let (tape, subscription, _) = stream.watch().await;
    stream.says("first").await;
    assert_eq!(stream.deliver(), 1);
    let few = tape.events().len();
    assert!(!told(&tape.events()).contains(&"snapshot".to_owned()), "a few small events all arrive");

    for index in 1..=3 {
        stream.says(&format!("{index}:{}", "a".repeat(900))).await;
    }
    assert_eq!(stream.deliver(), 1, "one delivery for all that waits");
    let events = tape.events();
    assert_eq!(told(&events[few..]), ["snapshot"]);
    assert_eq!(tape.view().unwrap().partial, Some(format!("3:{}", "a".repeat(900))));

    stream.says("Recovered").await;
    stream.deliver();
    assert_eq!(told(&tape.events()[few + 1..]), ["partial:Recovered"]);
    assert_eq!((tape.gaps(), tape.view().unwrap().partial.as_deref()), (0, Some("Recovered")));
    subscription.unsubscribe();
    stream.projection.close(None).await;
}

/// `BOT_LIVE_MAX_PENDING_BYTES`: without a limit of its own a projection keeps 8 MiB.
#[tokio::test(start_paused = true)]
async fn eight_mebibytes_may_wait_and_no_more() {
    let stream = Stream::new(Some(0), None, true);
    let (tape, subscription, _) = stream.watch().await;
    let megabyte = "b".repeat(1024 * 1024);
    for index in 1..=7 {
        stream.says(&format!("{index}{megabyte}")).await;
    }
    stream.deliver();
    let kept = tape.events();
    assert_eq!(told(&kept).iter().filter(|told| told.starts_with("partial:")).count(), 7);

    for index in 1..=8 {
        stream.says(&format!("{index}{megabyte}")).await;
    }
    stream.deliver();
    assert_eq!(told(&tape.events()[kept.len()..]), ["snapshot"]);
    subscription.unsubscribe();
    stream.projection.close(None).await;
}

// `live-stream-coalescer.ts`, which main tests only through the projections that own it.

type Updates = LiveUpdateCoalescer<&'static str, u32>;

#[test]
fn a_newer_value_replaces_the_waiting_one_in_its_place() {
    let mut updates = Updates::new(BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS);
    let Hold::Wait { window, after } = updates.hold_activity(1, false) else { panic!("a window opens") };
    assert_eq!(after, Duration::from_millis(40));
    assert_eq!(updates.hold_partial("a", false), Hold::Held);
    assert_eq!(updates.hold_activity(2, false), Hold::Held);
    assert_eq!((updates.held_partial(), updates.held_activity()), (Some(&"a"), Some(&2)));
    assert_eq!(updates.take_due(window), [HeldUpdate::Activity(2), HeldUpdate::Partial("a")]);
    assert_eq!((updates.held_partial(), updates.held_activity()), (None, None));
}

#[test]
fn a_window_that_was_sent_early_or_cleared_is_never_due() {
    let mut updates = Updates::new(40);
    let Hold::Wait { window: first, .. } = updates.hold_partial("a", false) else { panic!("a window opens") };
    assert_eq!(updates.take(), [HeldUpdate::Partial("a")]);
    let Hold::Wait { window: second, .. } = updates.hold_partial("b", false) else { panic!("a new window opens") };
    assert_eq!(updates.take_due(first), []);
    updates.clear();
    assert_eq!(updates.take_due(second), []);
    assert_eq!(updates.take(), []);
}

#[test]
fn a_cleared_value_or_no_window_is_sent_at_once() {
    let mut updates = Updates::new(40);
    assert!(matches!(updates.hold_activity(1, false), Hold::Wait { .. }));
    assert_eq!(updates.hold_partial("", true), Hold::Send);
    assert_eq!(updates.take(), [HeldUpdate::Activity(1), HeldUpdate::Partial("")]);
    assert_eq!(Updates::new(0).hold_partial("a", false), Hold::Send);
}
