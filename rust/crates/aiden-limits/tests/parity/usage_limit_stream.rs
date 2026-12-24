//! port-of: main/services/usage-limit-stream.test.ts
//!
//! A TS promise that waits on the gate is a thread here; the tests move the gate's own fake clock
//! and wait for the state the TS test settles into.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_generation_core::contracts::UsageOwner;
use aiden_limits::usage_limit_core::*;
use aiden_limits::usage_limit_stream::{
    ResponseRecorder, UsageLimitStreamOptions, spawn_waiting_out_usage_limits, stream_waiting_out_usage_limits,
};
use aiden_limits::zone::UTC;
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, EventStream, Model, StopReason as Stop};

use crate::support::utc;

/// Waits out `time` on the real clock.
fn pause(time: Duration) {
    let clock = SystemClock::new();
    while let Some(left) = time.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        std::thread::park_timeout(left);
    }
}

fn now() -> f64 {
    utc(2026, 9, 26, 15, 0)
}

fn model(api: &str) -> Model {
    Model {
        id: "opus".into(),
        provider: "anthropic".into(),
        api: api.into(),
        base_url: "https://fixture.invalid".into(),
        name: "Fixture".into(),
        input: vec!["text".into()],
        context_window: 200_000.0,
        max_tokens: 8_192.0,
        ..Model::default()
    }
}

type Timers = BTreeMap<u64, (f64, Box<dyn FnOnce() + Send>)>;

/// The gate's clock: timers run when the test advances it.
#[derive(Clone)]
struct FakeClock(Arc<Mutex<(f64, u64, Timers)>>);

impl FakeClock {
    fn time(&self) -> f64 {
        self.0.lock().unwrap().0
    }
    fn advance(&self, ms: f64) {
        let end = self.time() + ms;
        loop {
            let due = {
                let mut state = self.0.lock().unwrap();
                let next = state.2.iter().filter(|(_, t)| t.0 <= end).min_by(|a, b| a.1.0.total_cmp(&b.1.0));
                let id = next.map(|(id, _)| *id);
                let due = id.and_then(|id| state.2.remove(&id));
                if let Some((at, _)) = &due {
                    state.0 = state.0.max(*at);
                }
                due
            };
            let Some((_, callback)) = due else { break };
            callback();
        }
        self.0.lock().unwrap().0 = end;
    }
}

impl GateClock for FakeClock {
    fn now(&self) -> f64 {
        self.time()
    }
    fn set_timer(&self, ms: f64, callback: Box<dyn FnOnce() + Send>) -> u64 {
        let mut state = self.0.lock().unwrap();
        state.1 += 1;
        let (id, at) = (state.1, state.0 + ms.max(0.0));
        state.2.insert(id, (at, callback));
        id
    }
    fn clear_timer(&self, handle: u64) {
        self.0.lock().unwrap().2.remove(&handle);
    }
    fn random(&self) -> f64 {
        0.0
    }
}

/// A provider response, written out the way pi-ai streams it.
enum Script {
    Text(&'static str),
    Reject(&'static str, Option<u16>, Vec<(&'static str, &'static str)>),
    FailAfterText(&'static str, &'static str),
    Hang,
}

fn message(stop_reason: Stop, error: Option<&str>) -> AssistantMessage {
    AssistantMessage {
        stop_reason,
        error_message: error.map(str::to_owned),
        ..AssistantMessage::pending(&model("anthropic-messages"), now())
    }
}

type Open = Arc<Mutex<Vec<mpsc::Sender<AssistantMessageEvent>>>>;

fn scripted(script: Script, recorder: &ResponseRecorder, open: &Open) -> EventStream {
    let (tx, rx) = mpsc::channel();
    let error =
        |text: &str| AssistantMessageEvent::Error { reason: Stop::Error, error: message(Stop::Error, Some(text)) };
    let mut events = vec![AssistantMessageEvent::Start];
    let text = |text: &str| {
        [
            AssistantMessageEvent::TextStart { content_index: 0 },
            AssistantMessageEvent::TextDelta { content_index: 0, delta: text.into() },
            AssistantMessageEvent::TextEnd { content_index: 0, content: text.into() },
        ]
    };
    match script {
        // The provider keeps the response open and never answers.
        Script::Hang => open.lock().unwrap().push(tx.clone()),
        Script::Reject(text, status, headers) => {
            if let Some(status) = status {
                let headers: Vec<_> = headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
                recorder.record(status, &headers);
            }
            events.push(error(text));
        }
        Script::Text(content) => {
            events.extend(text(content));
            events.push(AssistantMessageEvent::Done { reason: Stop::Stop, message: message(Stop::Stop, None) });
        }
        Script::FailAfterText(content, failure) => {
            events.extend(text(content));
            events.push(error(failure));
        }
    }
    for event in events {
        tx.send(event).unwrap();
    }
    EventStream::new(rx, AbortHandle::new())
}

struct Fixture {
    clock: FakeClock,
    gate: UsageLimitGate,
    /// When each request went out.
    calls: Arc<Mutex<Vec<f64>>>,
    scripts: Arc<Mutex<VecDeque<Script>>>,
    limits: UsageLimitStreamOptions,
    open: Open,
}

fn hours(hours: f64) -> f64 {
    usage_limit_max_wait_ms(Some(hours))
}

fn fixture(scripts: Vec<Script>) -> Fixture {
    let clock = FakeClock(Arc::new(Mutex::new((now(), 0, BTreeMap::new()))));
    let gate = UsageLimitGate::new(Arc::new(clock.clone()));
    let at = clock.clone();
    Fixture {
        limits: UsageLimitStreamOptions {
            gate: gate.clone(),
            owner: UsageOwner::Chat("chat-1".into()),
            provider_label: "Claude".into(),
            max_wait_ms: Arc::new(|| hours(6.0)),
            before_send_refusal: None,
            now: Arc::new(move || at.time()),
            random: Arc::new(|| 0.0),
            zone: Arc::new(UTC),
            on_held: None,
            on_wait: None,
            on_give_up: None,
            mark_failure: None,
        },
        clock,
        gate,
        calls: Arc::default(),
        scripts: Arc::new(Mutex::new(scripts.into())),
        open: Arc::default(),
    }
}

/// A request in flight: its events once it ended.
struct Pending(std::thread::JoinHandle<Result<Vec<AssistantMessageEvent>, String>>);

impl Pending {
    fn events(self) -> Vec<AssistantMessageEvent> {
        self.0.join().unwrap().unwrap()
    }
    fn result(self) -> AssistantMessage {
        result(&self.events())
    }
}

fn result(events: &[AssistantMessageEvent]) -> AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. }) => {
            message.clone()
        }
        other => panic!("no final event: {other:?}"),
    }
}

fn kinds(events: &[AssistantMessageEvent]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start => "start",
            AssistantMessageEvent::TextStart { .. } => "text_start",
            AssistantMessageEvent::TextDelta { .. } => "text_delta",
            AssistantMessageEvent::TextEnd { .. } => "text_end",
            AssistantMessageEvent::Done { .. } => "done",
            AssistantMessageEvent::Error { .. } => "error",
            _ => "other",
        })
        .collect()
}

impl Fixture {
    fn call(&self) -> impl FnMut(&ResponseRecorder) -> Result<EventStream, String> + Send + use<> {
        let (clock, calls) = (self.clock.clone(), Arc::clone(&self.calls));
        let (scripts, open) = (Arc::clone(&self.scripts), Arc::clone(&self.open));
        move |recorder| {
            let script = scripts.lock().unwrap().pop_front().ok_or("No more scripted responses.")?;
            calls.lock().unwrap().push(clock.time());
            Ok(scripted(script, recorder, &open))
        }
    }
    fn send(&self) -> Pending {
        self.send_with(None)
    }
    fn send_with(&self, signal: Option<AbortSignal>) -> Pending {
        let (limits, mut call) = (self.limits.clone(), self.call());
        Pending(std::thread::spawn(move || {
            let mut events = Vec::new();
            let mut sink = |event| {
                events.push(event);
                true
            };
            stream_waiting_out_usage_limits(
                &model("anthropic-messages"),
                signal.as_ref(),
                &mut call,
                &limits,
                &mut sink,
            )?;
            Ok(events)
        }))
    }
    fn sent(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    /// `settle()`: until the request sits in the gate's line.
    fn until_waiting(&self, count: usize) {
        until("requests wait", || self.gate.waits().len() == count);
    }
}

fn until(what: &str, ready: impl Fn() -> bool) {
    let (clock, deadline) = (SystemClock::new(), Duration::from_secs(10));
    while !ready() {
        assert!(clock.monotonic() < deadline, "timed out: {what}");
        pause(Duration::from_millis(1));
    }
}

const RATE_LIMITED: &str = r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#;

fn limited(retry_after: &'static str) -> Script {
    Script::Reject(RATE_LIMITED, Some(429), vec![("retry-after", retry_after)])
}

fn keys() -> (String, String) {
    usage_limit_keys("anthropic", "opus")
}

/// ts: a chat reaching its cap during a rate-limit wait gives up the probe without sending
#[test]
fn a_chat_reaching_its_cap_during_a_rate_limit_wait_gives_up_the_probe_without_sending() {
    let refusal: Arc<Mutex<Option<String>>> = Arc::default();
    let mut f = fixture(vec![limited("10")]);
    let check = Arc::clone(&refusal);
    f.limits.before_send_refusal = Some(Arc::new(move || check.lock().unwrap().clone()));
    let pending = f.send();
    f.until_waiting(1);
    assert_eq!(f.sent(), 1);
    *refusal.lock().unwrap() = Some("This chat reached its spending limit.".into());
    f.clock.advance(15_000.0);
    assert_eq!(pending.result().error_message.as_deref(), Some("This chat reached its spending limit."));
    assert_eq!(f.sent(), 1);
    assert!(f.gate.entry(&keys().1).is_some(), "only a provider response can clear the limit");
}

/// ts: a rate limit before any content waits for the reset and sends the same request again
#[test]
fn a_rate_limit_before_any_content_waits_for_the_reset_and_sends_the_same_request_again() {
    let f = fixture(vec![
        Script::Reject(RATE_LIMITED, Some(429), vec![("retry-after", "40"), ("x-request-id", "secret-id")]),
        Script::Text("Hello again"),
    ]);
    let pending = f.send();
    f.until_waiting(1);
    assert_eq!(f.sent(), 1);
    let wait = f.gate.waits().remove(0);
    assert_eq!(wait.owner, UsageOwner::Chat("chat-1".into()));
    // retry-after 40 s, plus the 5 s cushion after a reset.
    assert_eq!(wait.next_try_at, now() + 45_000.0);
    assert_eq!(f.gate.entry(&keys().1).unwrap().reset_at, Some(now() + 40_000.0));

    f.clock.advance(44_999.0);
    assert_eq!(f.sent(), 1);
    f.clock.advance(1.0);
    let events = pending.events();
    assert_eq!(f.sent(), 2);
    assert_eq!(kinds(&events), ["start", "text_start", "text_delta", "text_end", "done"]);
    assert_eq!(result(&events).stop_reason, Stop::Stop);
    assert_eq!(f.gate.snapshot(), []);
}

/// ts: a failure after content goes through as it does today
#[test]
fn a_failure_after_content_goes_through_as_it_does_today() {
    let f = fixture(vec![Script::FailAfterText("Half an", RATE_LIMITED)]);
    let events = f.send().events();
    assert_eq!(kinds(&events), ["start", "text_start", "text_delta", "text_end", "error"]);
    assert_eq!(result(&events).error_message.as_deref(), Some(RATE_LIMITED));
    assert_eq!(f.sent(), 1);
}

/// ts: errors that are not usage limits are not retried
#[test]
fn errors_that_are_not_usage_limits_are_not_retried() {
    let text = r#"400 {"error":{"message":"invalid tool schema"}}"#;
    let f = fixture(vec![Script::Reject(text, Some(400), vec![])]);
    assert_eq!(f.send().result().error_message.as_deref(), Some(text));
    assert_eq!(f.sent(), 1);
    assert_eq!(f.gate.snapshot(), []);
}

/// ts: rejected responses are read through fetch only where the provider adapter accepts one
#[test]
fn rejected_responses_are_read_through_fetch_only_where_the_provider_adapter_accepts_one() {
    let headers = [("Retry-After".to_owned(), "90".to_owned()), ("set-cookie".to_owned(), "a=b".to_owned())];
    for api in ["anthropic-messages", "google-generative-ai", "google-vertex", "openai-responses"] {
        let recorder = ResponseRecorder::new(api);
        recorder.record(429, &headers);
        // Only rate-limit headers are kept.
        let seen = ProviderResponseObservation {
            status: Some(429),
            headers: vec![("retry-after".to_owned(), "90".to_owned())],
        };
        assert_eq!(recorder.observation(), Some(seen), "{api}");
    }
    let bedrock = ResponseRecorder::new("bedrock-converse-stream");
    bedrock.record(429, &headers);
    assert_eq!(bedrock.observation(), None);
    // Every adapter's response hook still reports an accepted response.
    bedrock.record(200, &headers);
    assert_eq!(bedrock.observation().and_then(|seen| seen.status), Some(200));
}

/// ts: the provider's retry header read through fetch decides the wait
#[test]
fn the_providers_retry_header_read_through_fetch_decides_the_wait() {
    let f = fixture(vec![limited("600"), Script::Text("ok")]);
    let pending = f.send();
    f.until_waiting(1);
    f.clock.advance(604_999.0);
    assert_eq!(f.sent(), 1);
    f.clock.advance(1.0);
    assert_eq!(pending.result().stop_reason, Stop::Stop);
    assert_eq!(*f.calls.lock().unwrap(), [now(), now() + 605_000.0]);
}

/// ts: a limit past the longest wait fails at once with its reset time, and turns the next request away
#[test]
fn a_limit_past_the_longest_wait_fails_at_once_with_its_reset_time_and_turns_the_next_request_away() {
    let text = "You have hit your ChatGPT usage limit (plus plan). Try again in ~420 min.";
    let f = fixture(vec![Script::Reject(text, None, vec![])]);
    let failed = f.send().result();
    assert_eq!(failed.stop_reason, Stop::Error);
    let shown = failed.error_message.unwrap();
    assert!(shown.starts_with(&format!("{text}\n\nAiden stopped waiting: the limit resets ")), "{shown}");
    assert!(shown.ends_with("after the longest wait you set (6 hours)."), "{shown}");
    assert_eq!(f.gate.entry("anthropic").unwrap().reset_at, Some(now() + 7.0 * 3_600_000.0));

    let refused = f.send().result().error_message.unwrap();
    assert_eq!(f.sent(), 1);
    let start = "Claude is still at its usage limit, and Aiden stopped waiting for it a few minutes ago. It resets ";
    assert!(refused.starts_with(start), "{refused}");
}

/// ts: with waiting off, a limit fails as it does today and nothing is held
#[test]
fn with_waiting_off_a_limit_fails_as_it_does_today_and_nothing_is_held() {
    let mut f = fixture(vec![Script::Reject(RATE_LIMITED, Some(429), vec![]), Script::Text("ok")]);
    f.limits.max_wait_ms = Arc::new(|| 0.0);
    assert_eq!(f.send().result().error_message.as_deref(), Some(RATE_LIMITED));
    assert_eq!(f.gate.snapshot(), []);
    assert_eq!(f.send().result().stop_reason, Stop::Stop);
    assert_eq!(f.sent(), 2);
}

/// ts: a held limit that clears after the longest wait ends the wait, including one already waiting when the setting changes
#[test]
fn a_held_limit_that_clears_after_the_longest_wait_ends_the_wait() {
    let max_hours = Arc::new(Mutex::new(1.0));
    let mut f = fixture(vec![Script::Reject(RATE_LIMITED, Some(429), vec![]), Script::Text("ok")]);
    let setting = Arc::clone(&max_hours);
    f.limits.max_wait_ms = Arc::new(move || hours(*setting.lock().unwrap()));
    // A four-hour hold left by an earlier run, or by another chat.
    let reset = now() + 4.0 * 3_600_000.0;
    f.gate.load(&[UsageLimitEntry {
        key: keys().0,
        provider_id: "anthropic".into(),
        model_id: None,
        since: now(),
        next_try_at: reset + 5_000.0,
        reset_at: Some(reset),
        attempts: 1.0,
        plan: false,
        refuse_until: None,
    }]);

    let joined = f.send().result();
    assert_eq!(joined.stop_reason, Stop::Error);
    let shown = joined.error_message.unwrap();
    assert!(shown.starts_with("Claude is at its usage limit.\n\nAiden stopped waiting: the limit resets "), "{shown}");
    assert!(shown.ends_with(", after the longest wait you set (1 hour)."), "{shown}");
    assert_eq!(f.sent(), 0);

    // Waiting under six hours, then the owner lowers it to one.
    *max_hours.lock().unwrap() = 6.0;
    let waiting = f.send();
    f.until_waiting(1);
    f.gate.set_max_wait(hours(1.0));
    assert!(waiting.result().error_message.unwrap().ends_with("after the longest wait you set (1 hour)."));
    assert_eq!(f.gate.waits(), []);
    assert_eq!(f.sent(), 0);

    // Turned off during a wait: the request goes straight through once, and a rejection fails as
    // it would with waiting off.
    let sent = f.send();
    f.until_waiting(1);
    f.gate.set_max_wait(0.0);
    let rejected = sent.result();
    assert_eq!(rejected.stop_reason, Stop::Error);
    assert!(rejected.error_message.unwrap().starts_with("429 "));
    assert_eq!(f.sent(), 1);
    assert_eq!(f.gate.waits(), []);
}

/// ts: a request is held while it waits for the reset, and not once its test request is out
#[test]
fn a_request_is_held_while_it_waits_for_the_reset_and_not_once_its_test_request_is_out() {
    let owner = UsageOwner::Bot("bot-1".into());
    let mut f = fixture(vec![limited("60"), Script::Hang]);
    f.limits.owner = owner.clone();
    let pending = f.send();
    f.until_waiting(1);
    assert_eq!(f.sent(), 1);
    assert!(f.gate.is_held(&owner));
    assert!(!f.gate.is_held(&UsageOwner::Bot("bot-2".into())));

    // The reset passes: the test request goes out and the provider never answers.
    f.clock.advance(65_000.0);
    until("the test is out", || f.sent() == 2);
    assert!(!f.gate.is_held(&owner));
    assert_eq!(f.gate.waits().iter().map(|wait| wait.trying).collect::<Vec<_>>(), [true]);
    // End the hanging response so the thread ends with the test.
    until("the response is open", || f.open.lock().unwrap().len() == 1);
    f.open.lock().unwrap().clear();
    pending.events();
}

/// ts: stopping a waiting reply ends it as stopped without another request
#[test]
fn stopping_a_waiting_reply_ends_it_as_stopped_without_another_request() {
    let f = fixture(vec![limited("300")]);
    let signal = AbortSignal::new();
    let pending = f.send_with(Some(signal.clone()));
    f.until_waiting(1);
    signal.abort();
    assert_eq!(pending.result().stop_reason, Stop::Aborted);
    assert_eq!(f.sent(), 1);
    assert_eq!(f.gate.waits(), []);
}

/// ts: an error the stream function throws reaches the caller unchanged
#[test]
fn an_error_the_stream_function_throws_reaches_the_caller_unchanged() {
    let f = fixture(vec![]);
    assert_eq!(f.send().0.join().unwrap().unwrap_err(), "No more scripted responses.");
}

/// ts: the synchronous form returns its stream at once and fills it after the wait
#[test]
fn the_synchronous_form_returns_its_stream_at_once_and_fills_it_after_the_wait() {
    let mut f = fixture(vec![
        Script::Reject("usage_limit_reached: The usage limit has been reached", None, vec![]),
        Script::Text("Back"),
    ]);
    f.limits.owner = UsageOwner::Bot("bot-1".into());
    f.limits.provider_label = "ChatGPT".into();
    f.limits.max_wait_ms = Arc::new(|| hours(1.0));
    let mut stream = spawn_waiting_out_usage_limits(model("openai-codex-responses"), None, f.call(), f.limits.clone());
    f.until_waiting(1);
    assert!(stream.next_event_timeout(Duration::from_millis(20)).is_err(), "nothing shows during the wait");
    let wait = f.gate.waits().remove(0);
    assert_eq!((wait.owner, wait.next_try_at), (UsageOwner::Bot("bot-1".into()), now() + 15.0 * 60_000.0));
    f.clock.advance(15.0 * 60_000.0);
    let events: Vec<_> = stream.collect();
    assert_eq!(kinds(&events).last(), Some(&"done"));
    assert_eq!(result(&events).stop_reason, Stop::Stop);
}

/// ts: requests that hit a limit another request holds wait behind its test
#[test]
fn requests_that_hit_a_limit_another_request_holds_wait_behind_its_test() {
    let f = fixture(vec![]);
    let sent: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let finished: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    // Both go out before either is rejected.
    let both_out = Arc::new(std::sync::Barrier::new(2));
    let mut threads = Vec::new();
    for (index, id) in ["a", "b"].into_iter().enumerate() {
        let mut limits = f.limits.clone();
        limits.owner = UsageOwner::Chat(id.into());
        let (sent_by, done, barrier) = (Arc::clone(&sent), Arc::clone(&finished), Arc::clone(&both_out));
        let (gate, open) = (f.gate.clone(), Arc::clone(&f.open));
        let mut scripts = VecDeque::from([limited("60"), Script::Text(id)]);
        threads.push(std::thread::spawn(move || {
            let mut call = |recorder: &ResponseRecorder| {
                sent_by.lock().unwrap().push(id);
                if scripts.len() == 2 {
                    barrier.wait();
                    // "a" is rejected first, as in the TS microtask order.
                    if id == "b" {
                        until("a holds the limit", || !gate.waits().is_empty());
                    }
                }
                Ok(scripted(scripts.pop_front().unwrap(), recorder, &open))
            };
            let mut sink = |_| true;
            stream_waiting_out_usage_limits(&model("anthropic-messages"), None, &mut call, &limits, &mut sink).unwrap();
            done.lock().unwrap().push(id);
        }));
        until("the request is out", || sent.lock().unwrap().len() > index);
    }
    f.until_waiting(2);
    assert_eq!(*sent.lock().unwrap(), ["a", "b"]);
    assert_eq!(f.gate.waits().iter().filter(|wait| wait.testing).count(), 1);
    f.clock.advance(65_000.0);
    until("the test answered", || *finished.lock().unwrap() == ["a"]);
    assert_eq!(*sent.lock().unwrap(), ["a", "b", "a"]);
    f.clock.advance(1_000.0);
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(*sent.lock().unwrap(), ["a", "b", "a", "b"]);
    assert_eq!(*finished.lock().unwrap(), ["a", "b"]);
}
