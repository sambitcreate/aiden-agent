//! `usage-limit-stream.ts`: the request side of waiting out usage limits. A request asks the gate
//! before it sends, reads the status and rate-limit headers of the provider's response, and holds
//! back the opening `start` event until the response shows content. A rejection that arrives
//! before any content and reads as a usage limit is never shown: the request waits and sends
//! again with the same model, context and options. Once content has streamed, a failure goes
//! through, so nothing the person saw is replayed.
//!
//! Streams here are blocking, so a wait holds the calling thread
//! ([`stream_waiting_out_usage_limits`]) or one of its own ([`spawn_waiting_out_usage_limits`]).

use std::sync::{Arc, Mutex, PoisonError, mpsc};

use aiden_generation_core::contracts::UsageOwner;
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, EventStream, Model, StopReason};

use crate::usage_limit_core::{
    DecideInput, GiveUpReason, ProviderResponseObservation, UsageLimitDecision, UsageLimitEntry, UsageLimitScope,
    UsageLimitVerdict, classify_usage_limit, decide_usage_limit_wait, usage_limit_give_up_note, usage_limit_keys,
    usage_limit_refused_message,
};
use crate::usage_limit_gate::{
    AbortSignal, UsageLimitAcquireOptions, UsageLimitGate, UsageLimitTicket, UsageLimitWait,
};
use crate::zone::LocalZone;

/// `FETCH_OBSERVABLE_APIS`: providers whose rejected responses' headers are read. Bedrock reports
/// none, so its limits are read from the error text.
const REJECTION_OBSERVABLE_APIS: [&str; 9] = [
    "anthropic-messages",
    "google-generative-ai",
    "google-vertex",
    "openai-completions",
    "openai-responses",
    "azure-openai-responses",
    "openai-codex-responses",
    "mistral-conversations",
    "pi-messages",
];

/// `RATE_LIMIT_HEADER`: only rate-limit headers are kept from a response.
fn is_rate_limit_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["retry-after", "x-ratelimit-", "ratelimit-", "anthropic-ratelimit-", "x-codex-primary-", "x-codex-secondary-"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// What one attempt records from its provider responses (`usageLimitObservedOptions`).
#[derive(Debug, Clone)]
pub struct ResponseRecorder {
    rejections: bool,
    seen: Arc<Mutex<Option<ProviderResponseObservation>>>,
}

impl ResponseRecorder {
    /// A recorder for one request to a provider that speaks `api`.
    pub fn new(api: &str) -> Self {
        Self { rejections: REJECTION_OBSERVABLE_APIS.contains(&api), seen: Arc::default() }
    }

    /// A response arrived.
    pub fn record(&self, status: u16, headers: &[(String, String)]) {
        if !self.rejections && !(200..300).contains(&status) {
            return;
        }
        let headers = headers
            .iter()
            .filter(|(name, value)| is_rate_limit_header(name) && value.encode_utf16().count() <= 512)
            .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
            .collect();
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(ProviderResponseObservation { status: Some(status), headers });
    }

    /// The last response's status and rate-limit headers.
    pub fn observation(&self) -> Option<ProviderResponseObservation> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// `UsageLimitWaitEvent` of a give-up.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimitGiveUp {
    /// Who waited.
    pub owner: UsageOwner,
    /// The model's provider.
    pub provider_id: String,
    /// The provider's name.
    pub provider_label: String,
    /// Why.
    pub reason: GiveUpReason,
    /// The reset, when known.
    pub reset_at: Option<f64>,
    /// Whether the request had waited.
    pub waited: bool,
    /// The longest wait then.
    pub max_wait_ms: f64,
}

type Callback<T> = Arc<dyn Fn(T) + Send + Sync>;

/// `UsageLimitStreamOptions`.
#[derive(Clone)]
pub struct UsageLimitStreamOptions {
    /// The shared gate.
    pub gate: UsageLimitGate,
    /// Who sends.
    pub owner: UsageOwner,
    /// The provider's name as the person knows it.
    pub provider_label: String,
    /// The longest wait now, read at every hit, so a Settings change applies to running waits.
    pub max_wait_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// A local spending refusal, checked again after every wait, before provider I/O.
    pub before_send_refusal: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// `Date.now()`.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// `Math.random()`.
    pub random: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Local time, for reset times in messages.
    pub zone: Arc<dyn LocalZone>,
    /// The request is held behind a limit.
    pub on_held: Option<Callback<UsageLimitWait>>,
    /// The request met a limit and waits for it.
    pub on_wait: Option<Callback<UsageLimitEntry>>,
    /// The wait was given up.
    pub on_give_up: Option<Callback<UsageLimitGiveUp>>,
    /// `markUsageLimitFailure`: marks a give-up's reply so nothing retries it.
    pub mark_failure: Option<fn(&mut AssistantMessage)>,
}

impl std::fmt::Debug for UsageLimitStreamOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageLimitStreamOptions").field("owner", &self.owner).finish_non_exhaustive()
    }
}

impl UsageLimitStreamOptions {
    fn give_up(&self, model: &Model, reason: GiveUpReason, reset_at: Option<f64>, waited: bool, max_wait_ms: f64) {
        if let Some(notify) = &self.on_give_up {
            notify(UsageLimitGiveUp {
                owner: self.owner.clone(),
                provider_id: model.provider.clone(),
                provider_label: self.provider_label.clone(),
                reason,
                reset_at,
                waited,
                max_wait_ms,
            });
        }
    }

    fn failure(&self, mut message: AssistantMessage) -> AssistantMessageEvent {
        if let Some(mark) = self.mark_failure {
            mark(&mut message);
        }
        AssistantMessageEvent::Error { reason: StopReason::Error, error: message }
    }
}

/// `terminalMessage`: a reply that never reached the provider.
pub fn terminal_message(model: &Model, stop_reason: StopReason, error_message: &str, now: f64) -> AssistantMessage {
    AssistantMessage {
        stop_reason,
        error_message: Some(error_message.to_owned()),
        ..AssistantMessage::pending(model, now)
    }
}

/// Sends one model request through the gate, waiting out usage limits that reject it before any
/// content, and hands the events the caller reads to `sink` (false once the reader is gone).
/// `call` sends one request and records its responses.
///
/// # Errors
/// The error `call` returned, as the unwrapped call would.
pub fn stream_waiting_out_usage_limits(
    model: &Model,
    signal: Option<&AbortSignal>,
    call: &mut dyn FnMut(&ResponseRecorder) -> Result<EventStream, String>,
    limits: &UsageLimitStreamOptions,
    sink: &mut dyn FnMut(AssistantMessageEvent) -> bool,
) -> Result<(), String> {
    let gate = &limits.gate;
    let refused_locally = || limits.before_send_refusal.as_ref().and_then(|check| check());
    let error = |text: &str| AssistantMessageEvent::Error {
        reason: StopReason::Error,
        error: terminal_message(model, StopReason::Error, text, (limits.now)()),
    };
    let mut max_wait_ms = (limits.max_wait_ms)();
    // With waiting off, requests go straight through.
    if max_wait_ms <= 0.0 {
        if let Some(refusal) = refused_locally() {
            sink(error(&refusal));
            return Ok(());
        }
        forward(call(&ResponseRecorder::new(&model.api))?, sink);
        return Ok(());
    }
    let (account_key, model_key) = usage_limit_keys(&model.provider, &model.id);
    let order = [account_key.clone(), model_key.clone()];
    let mut previous: Option<UsageLimitTicket> = None;
    loop {
        let handle = gate.acquire(
            &order,
            UsageLimitAcquireOptions {
                signal: signal.cloned(),
                previous: previous.clone(),
                max_wait_ms: Some(max_wait_ms),
                ..UsageLimitAcquireOptions::new(limits.owner.clone(), &limits.provider_label, &model.id)
            },
        );
        if handle.ticket().is_none()
            && let Some(on_held) = &limits.on_held
            && let Some(wait) = gate.waits().into_iter().find(|wait| wait.owner == limits.owner)
        {
            on_held(wait);
        }
        let ticket = handle.wait();
        let (tested_key, testing, off) = match &ticket {
            UsageLimitTicket::Aborted => {
                let message = terminal_message(model, StopReason::Aborted, "Request was aborted", (limits.now)());
                sink(AssistantMessageEvent::Error { reason: StopReason::Aborted, error: message });
                return Ok(());
            }
            UsageLimitTicket::TooLong { reset_at, max_wait_ms, waited } => {
                // A limit another request (or an earlier run) holds clears after the longest wait.
                let reason = GiveUpReason::BeyondMaxWait;
                limits.give_up(model, reason, *reset_at, previous.is_some() || *waited, *max_wait_ms);
                let now = (limits.now)();
                let note = usage_limit_give_up_note(reason, *reset_at, *max_wait_ms, now, &*limits.zone);
                let text = format!("{} is at its usage limit.\n\n{note}", limits.provider_label);
                sink(limits.failure(terminal_message(model, StopReason::Error, &text, now)));
                return Ok(());
            }
            UsageLimitTicket::Refused { reset_at } => {
                let now = (limits.now)();
                let text = usage_limit_refused_message(&limits.provider_label, *reset_at, now, &*limits.zone);
                sink(limits.failure(terminal_message(model, StopReason::Error, &text, now)));
                return Ok(());
            }
            UsageLimitTicket::Send { key, testing, off, .. } => (key.clone(), *testing, *off),
        };
        if let Some(refusal) = refused_locally() {
            // A local refusal tells us nothing about the provider. Hand the probe to the next waiter.
            gate.release(&ticket);
            sink(error(&refusal));
            return Ok(());
        }
        let recorder = ResponseRecorder::new(&model.api);
        let mut stream = match call(&recorder) {
            Ok(stream) => stream,
            Err(error) => {
                gate.release(&ticket);
                return Err(error);
            }
        };
        // Read until the response shows content or ends, keeping what was read.
        let mut opening: Vec<AssistantMessageEvent> = Vec::new();
        let last = loop {
            match stream.next_event() {
                Some(AssistantMessageEvent::Start) => opening.push(AssistantMessageEvent::Start),
                last => break last,
            }
        };
        let Some(AssistantMessageEvent::Error { reason, error }) = last else {
            match last {
                None => gate.release(&ticket),
                Some(_) => gate.answered(&ticket),
            }
            if opening.into_iter().chain(last).all(&mut *sink) {
                forward(stream, sink);
            } else {
                stream.abort_handle().abort();
            }
            return Ok(());
        };
        let mut finish = |error: AssistantMessageEvent| {
            if opening.drain(..).all(&mut *sink) {
                sink(error);
            }
        };
        if error.stop_reason == StopReason::Aborted || signal.is_some_and(AbortSignal::aborted) {
            gate.release(&ticket);
            finish(AssistantMessageEvent::Error { reason, error });
            return Ok(());
        }
        let at = (limits.now)();
        let verdict = classify_usage_limit(error.error_message.as_deref(), recorder.observation().as_ref(), at);
        let account_wide = match &verdict {
            UsageLimitVerdict::None => {
                gate.answered(&ticket);
                finish(AssistantMessageEvent::Error { reason, error });
                return Ok(());
            }
            UsageLimitVerdict::Stop { .. } => true,
            UsageLimitVerdict::Wait { scope, .. } => *scope == UsageLimitScope::Account,
        };
        // Turned off during the wait: fail as a request with waiting off would.
        max_wait_ms = if off { 0.0 } else { (limits.max_wait_ms)() };
        let key = if account_wide { &account_key } else { &model_key };
        let model_id = (!account_wide).then_some(model.id.as_str());
        // The test of one limit met a different one: the limit it tested is gone.
        let own_test = testing && tested_key.as_ref() == Some(key);
        if testing && !own_test {
            gate.answered(&ticket);
        }
        let existing = gate.entry(key);
        if matches!(verdict, UsageLimitVerdict::Wait { .. }) && existing.is_some() && !own_test && max_wait_ms > 0.0 {
            // Another request already holds this limit (or just gave it up): wait behind its test.
            previous = Some(ticket);
            continue;
        }
        let decision = decide_usage_limit_wait(&DecideInput {
            verdict,
            existing: existing.as_ref(),
            key,
            provider_id: &model.provider,
            model_id,
            max_wait_ms,
            now: at,
            random: (limits.random)(),
        });
        match decision {
            UsageLimitDecision::Wait(entry) => {
                gate.hold(entry.clone());
                if let Some(on_wait) = &limits.on_wait {
                    on_wait(entry);
                }
                previous = Some(ticket);
            }
            UsageLimitDecision::GiveUp { reason: why, reset_at } => {
                match why {
                    // Only a wait that ran out turns the line away; the rest fail one by one.
                    GiveUpReason::BeyondMaxWait | GiveUpReason::BackoffExhausted => {
                        gate.refuse(key, &model.provider, model_id, reset_at, Some(&ticket));
                    }
                    // Waiting was turned off during the wait: the limit stops holding anyone.
                    GiveUpReason::Off if own_test => gate.answered(&ticket),
                    _ => gate.release(&ticket),
                }
                limits.give_up(model, why, reset_at, previous.is_some(), max_wait_ms);
                let note = usage_limit_give_up_note(why, reset_at, max_wait_ms, at, &*limits.zone);
                let mut error = error;
                if !note.is_empty() {
                    let base = error
                        .error_message
                        .as_deref()
                        .map(aiden_shared::js::trim)
                        .filter(|text| !text.is_empty())
                        .map_or_else(
                            || format!("{} rejected the request because of a usage limit.", limits.provider_label),
                            str::to_owned,
                        );
                    error.error_message = Some(format!("{base}\n\n{note}"));
                }
                finish(limits.failure(error));
                return Ok(());
            }
        }
    }
}

fn forward(mut stream: EventStream, sink: &mut dyn FnMut(AssistantMessageEvent) -> bool) {
    while let Some(event) = stream.next_event() {
        if !sink(event) {
            stream.abort_handle().abort();
            return;
        }
    }
}

/// `streamSimpleWaitingOutUsageLimits`: the stream is returned at once and fills when the request
/// is allowed to send. An error from `call` ends it as a failed reply.
pub fn spawn_waiting_out_usage_limits(
    model: Model,
    signal: Option<AbortSignal>,
    mut call: impl FnMut(&ResponseRecorder) -> Result<EventStream, String> + Send + 'static,
    limits: UsageLimitStreamOptions,
) -> EventStream {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut sink = |event| sender.send(event).is_ok();
        if let Err(error) = stream_waiting_out_usage_limits(&model, signal.as_ref(), &mut call, &limits, &mut sink) {
            let aborted = signal.as_ref().is_some_and(AbortSignal::aborted);
            let reason = if aborted { StopReason::Aborted } else { StopReason::Error };
            sink(AssistantMessageEvent::Error {
                reason,
                error: terminal_message(&model, reason, &error, (limits.now)()),
            });
        }
    });
    EventStream::new(receiver, AbortHandle::new())
}
