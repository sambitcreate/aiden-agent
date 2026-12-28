//! port-of: main/services/bot-runtime/bot-reply-silence.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_reply_silence::{
    BOT_REPLY_SILENCE_MS, BotReplyEventSender, BotReplyEventStream, BotReplySilenceOptions, SilenceTimerHandle,
    with_bot_reply_silence_limit,
};
use aiden_core::{AwakeTimeSource, AwakeTimeoutOptions, AwakeTimerScheduler, Clock, FakeClock};
use aiden_pi_ai::event::{AbortHandle, AssistantMessageEvent, MAX_CONTENT_BLOCKS};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ToolCall, Usage};
use tokio::task::JoinHandle;

fn make_message(content: Vec<Content>, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content,
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        model: "test-model".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

struct FakeTimer {
    cb: Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>,
    ms: u64,
    cancelled: Mutex<bool>,
}

struct FakeTimerHandle(Arc<FakeTimer>);

impl SilenceTimerHandle for FakeTimerHandle {
    fn cancel(&self) {
        *self.0.cancelled.lock().unwrap() = true;
    }
}

type Timers = Arc<Mutex<Vec<Arc<FakeTimer>>>>;

fn recording(timers: &Timers) -> AwakeTimerScheduler {
    let timers = Arc::clone(timers);
    Arc::new(move |cb, ms| {
        let timer = Arc::new(FakeTimer { cb: Mutex::new(Some(cb)), ms, cancelled: Mutex::new(false) });
        timers.lock().unwrap().push(Arc::clone(&timer));
        Box::new(FakeTimerHandle(timer))
    })
}

/// A clock whose monotonic half pauses while the computer sleeps.
#[derive(Clone, Default)]
struct AwakeClock {
    awake: FakeClock,
    asleep_ms: Arc<std::sync::atomic::AtomicI64>,
}

impl Clock for AwakeClock {
    fn now_ms(&self) -> i64 {
        self.awake.now_ms() + self.asleep_ms.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn monotonic(&self) -> std::time::Duration {
        self.awake.monotonic()
    }
}

struct Harness {
    source: BotReplyEventSender,
    timers: Timers,
    silenced: Arc<Mutex<Vec<AssistantMessage>>>,
    seen: Arc<Mutex<Vec<AssistantMessageEvent>>>,
    reading: JoinHandle<Option<AssistantMessage>>,
    outer: AbortHandle,
    source_signal: AbortHandle,
}

impl Harness {
    fn setup() -> Self {
        Self::with_options(|timers| BotReplySilenceOptions {
            set_timer: Some(recording(timers)),
            ..BotReplySilenceOptions::default()
        })
    }

    /// The default timer, sliced over the recorded ones and measured with `clock`.
    fn on_clock(clock: &AwakeClock) -> Self {
        let time = AwakeTimeSource::Clock(Arc::new(clock.clone()));
        Self::with_options(|timers| BotReplySilenceOptions {
            timer_options: Some(AwakeTimeoutOptions::new(time, recording(timers))),
            ..BotReplySilenceOptions::default()
        })
    }

    fn with_options(options: impl FnOnce(&Timers) -> BotReplySilenceOptions) -> Self {
        let (source_tx, source_rx) = BotReplyEventStream::channel();
        let timers = Timers::default();
        let silenced: Arc<Mutex<Vec<AssistantMessage>>> = Arc::new(Mutex::new(Vec::new()));
        let outer = AbortHandle::new();
        let captured_signal: Arc<Mutex<Option<AbortHandle>>> = Arc::new(Mutex::new(None));

        let silenced_clone = Arc::clone(&silenced);
        let sig_clone = Arc::clone(&captured_signal);

        let mut output = with_bot_reply_silence_limit(
            Some(outer.clone()),
            make_message(Vec::new(), StopReason::Stop),
            move |sig| {
                *sig_clone.lock().unwrap() = Some(sig);
                source_rx
            },
            BotReplySilenceOptions {
                on_silenced: Some(Arc::new(move |m| {
                    silenced_clone.lock().unwrap().push(m.clone());
                })),
                ..options(&timers)
            },
        );

        let seen: Arc<Mutex<Vec<AssistantMessageEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let reading = tokio::spawn(async move {
            while let Some(ev) = output.next().await {
                seen_clone.lock().unwrap().push(ev);
            }
            output.result().await
        });

        let source_signal = captured_signal.lock().unwrap().clone().unwrap();
        Self { source: source_tx, timers, silenced, seen, reading, outer, source_signal }
    }

    fn live(&self) -> Vec<Arc<FakeTimer>> {
        self.timers.lock().unwrap().iter().filter(|t| !*t.cancelled.lock().unwrap()).cloned().collect()
    }

    /// Fire the one waiting timer and return how long it was set for.
    async fn fire(&self) -> u64 {
        let live = self.live();
        assert_eq!(live.len(), 1, "one timer waits at a time");
        *live[0].cancelled.lock().unwrap() = true;
        let cb = live[0].cb.lock().unwrap().take().unwrap();
        cb();
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        live[0].ms
    }

    async fn say(&self, text: &str) {
        self.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: text.to_owned() }).await;
    }

    async fn send(&self, event: AssistantMessageEvent) {
        self.source.push(event);
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }
}

/// ts: a reply that goes quiet after its words ends as finished, keeps its text, and cancels the stuck request
#[tokio::test]
async fn a_reply_that_goes_quiet_after_its_words_ends_as_finished_keeps_its_text_and_cancels_the_stuck_request() {
    let h = Harness::setup();
    h.send(AssistantMessageEvent::Start).await;
    assert!(h.live().is_empty(), "nothing is timed before the first words");
    h.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: "Here's where things stand.".to_owned() }).await;
    let live = h.live();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].ms, BOT_REPLY_SILENCE_MS);
    let cb = live[0].cb.lock().unwrap().take().unwrap();
    cb();
    let result = h.reading.await.unwrap().unwrap();
    let seen = h.seen.lock().unwrap().clone();
    assert!(matches!(seen.last(), Some(AssistantMessageEvent::Done { .. })));
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(
        result.content,
        vec![Content::Text(TextContent { text: "Here's where things stand.".to_owned(), text_signature: None })],
        "the words the person saw are the reply"
    );
    assert!(h.source_signal.is_aborted(), "the stuck request is cancelled");
    assert_eq!(h.silenced.lock().unwrap().len(), 1);
    // A late event from the cancelled request changes nothing.
    h.source.push(AssistantMessageEvent::TextDelta { content_index: 0, delta: " more".to_owned() });
    tokio::task::yield_now().await;
    assert_eq!(h.seen.lock().unwrap().len(), 3);
}

/// Rust-only: an event may name any block; the kept reply must not grow to it.
#[tokio::test]
async fn a_block_past_the_limit_does_not_grow_the_kept_reply() {
    let h = Harness::setup();
    h.send(AssistantMessageEvent::Start).await;
    h.say("Here's where things stand.").await;
    h.send(AssistantMessageEvent::TextDelta { content_index: MAX_CONTENT_BLOCKS, delta: "far".to_owned() }).await;
    h.fire().await;
    let result = h.reading.await.unwrap().unwrap();
    assert_eq!(result.content, [Content::text("Here's where things stand.")]);
}

/// ts: a reply that finishes on its own passes through untouched and leaves no timer
#[tokio::test]
async fn a_reply_that_finishes_on_its_own_passes_through_untouched_and_leaves_no_timer() {
    let h = Harness::setup();
    h.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: "Done.".to_owned() }).await;
    let done = make_message(
        vec![Content::Text(TextContent { text: "Here's where things stand.".to_owned(), text_signature: None })],
        StopReason::Stop,
    );
    h.send(AssistantMessageEvent::Done { reason: StopReason::Stop, message: done }).await;
    h.source.end(None);
    let Harness { reading, timers, source_signal, silenced, .. } = h;
    let result = reading.await.unwrap().unwrap();
    assert!(timers.lock().unwrap().iter().all(|t| *t.cancelled.lock().unwrap()));
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert!(!source_signal.is_aborted());
    assert!(silenced.lock().unwrap().is_empty());
}

/// ts: a tool call being written is never cut off, however quiet
#[tokio::test]
async fn a_tool_call_being_written_is_never_cut_off_however_quiet() {
    let h = Harness::setup();
    h.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: "Let me check.".to_owned() }).await;
    h.send(AssistantMessageEvent::ToolcallStart {
        content_index: 1,
        partial: ToolCall {
            id: "t1".to_owned(),
            name: "read".to_owned(),
            arguments: aiden_json::Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        },
    })
    .await;
    assert!(h.live().is_empty(), "the quiet timer stops once a tool call is in flight");
    h.outer.abort();
    for _ in 0..20 {
        if h.source_signal.is_aborted() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(h.source_signal.is_aborted(), "the person's Stop still reaches the request");
}

/// rust-only: #1146: a custom setTimer takes precedence over timerOptions
#[tokio::test]
async fn a_custom_timer_takes_precedence_over_the_awake_timer_options() {
    let unused = Timers::default();
    let time = AwakeTimeSource::Clock(Arc::new(AwakeClock::default()));
    let options = AwakeTimeoutOptions::new(time, recording(&unused));
    let h = Harness::with_options(|timers| BotReplySilenceOptions {
        set_timer: Some(recording(timers)),
        timer_options: Some(options),
        ..BotReplySilenceOptions::default()
    });
    h.say("Here's where things stand.").await;
    assert_eq!(h.live().iter().map(|timer| timer.ms).collect::<Vec<_>>(), [BOT_REPLY_SILENCE_MS]);
    assert!(unused.lock().unwrap().is_empty());
    h.outer.abort();
}

/// rust-only: #1146: a 5-minute clock jump during a 2-minute silence window does not emit stop on wake, while 2 awake minutes still end the reply
#[tokio::test]
async fn sleep_during_the_silence_window_does_not_end_the_reply_but_two_awake_minutes_do() {
    let clock = AwakeClock::default();
    let h = Harness::on_clock(&clock);
    h.say("Here's where things stand.").await;
    clock.asleep_ms.fetch_add(5 * 60_000, std::sync::atomic::Ordering::SeqCst);
    h.fire().await;
    assert!(h.silenced.lock().unwrap().is_empty(), "waking must not end the reply");
    assert!(!h.source_signal.is_aborted());
    assert!(!h.seen.lock().unwrap().iter().any(|event| matches!(event, AssistantMessageEvent::Done { .. })));
    let mut awake = 0;
    while awake < BOT_REPLY_SILENCE_MS {
        assert!(h.silenced.lock().unwrap().is_empty());
        let slice = h.live()[0].ms;
        clock.awake.advance(slice);
        awake += h.fire().await;
    }
    assert_eq!(h.silenced.lock().unwrap().len(), 1);
    assert!(h.source_signal.is_aborted());
    assert_eq!(h.reading.await.unwrap().unwrap().stop_reason, StopReason::Stop);
}

/// rust-only: #1146: a 2-minute reply-silence budget still counts when every timer slice fires 5s late
#[tokio::test]
async fn the_silence_window_still_counts_when_every_slice_fires_late() {
    let clock = AwakeClock::default();
    let h = Harness::on_clock(&clock);
    h.say("Here's where things stand.").await;
    let mut slices = 0;
    while h.silenced.lock().unwrap().is_empty() && slices < 20 {
        clock.awake.advance(h.live()[0].ms + 5_000);
        h.fire().await;
        slices += 1;
    }
    assert_eq!(slices, 6, "120 s of 20 s slices ends on the sixth");
}
