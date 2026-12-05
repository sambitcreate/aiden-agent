//! `createSpendingMeter` (`main/services/spending-service.ts`): wraps a stream function so each
//! response's cost counts toward its owner's limit.
//!
//! TS counts asynchronously and `settled()` waits; here a response is counted when its terminal
//! event is read, so `settled()` only reports the first failure.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, EventStream, Model, StopReason, Usage};

use crate::dispatch_ledger::SpendingDispatchError;
use crate::spending_core::SpendingOwner;
use crate::spending_service::{SpendingService, response_cost_usd};

/// What the meter needs from the service (`Pick<SpendingService, "refusal" | "record">`).
pub trait SpendingRecorder: Send + Sync {
    /// `refusal(owner)`.
    fn refusal(&self, owner: &SpendingOwner) -> Result<Option<String>, SpendingDispatchError>;
    /// `record(owner, usd)`.
    fn record(&self, owner: &SpendingOwner, usd: f64) -> Result<(), SpendingDispatchError>;
}

impl SpendingRecorder for SpendingService {
    fn refusal(&self, owner: &SpendingOwner) -> Result<Option<String>, SpendingDispatchError> {
        SpendingService::refusal(self, owner, None)
    }

    fn record(&self, owner: &SpendingOwner, usd: f64) -> Result<(), SpendingDispatchError> {
        SpendingService::record(self, owner, usd)
    }
}

/// `SpendingMeterOptions`.
pub struct SpendingMeterOptions {
    /// The ledger.
    pub spending: Arc<dyn SpendingRecorder>,
    /// Whose responses.
    pub owner: SpendingOwner,
    /// Whether this runtime's requests cost money; read once. An error counts.
    pub counts: Box<dyn Fn() -> Result<bool, String> + Send + Sync>,
    /// Check the owner's limit immediately before each request.
    pub refuse: bool,
}

struct State {
    counts: Option<bool>,
    failure: Option<SpendingDispatchError>,
}

/// `SpendingMeter`.
#[derive(Clone)]
pub struct SpendingMeter {
    options: Arc<SpendingMeterOptions>,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for SpendingMeter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpendingMeter").finish_non_exhaustive()
    }
}

/// `terminalMessage(model, "error", message)`.
pub fn terminal_message(
    model: &Model,
    stop_reason: StopReason,
    error_message: &str,
    timestamp: f64,
) -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: model.api.clone(),
        provider: model.provider.clone(),
        model: model.id.clone(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: Some(error_message.to_owned()),
        raw_stop_reason: None,
        end_turn: None,
        duration_ms: None,
        timestamp,
    }
}

/// `terminalStream(message)`: one `error` event.
pub fn terminal_stream(message: AssistantMessage) -> EventStream {
    let (sender, receiver) = mpsc::channel();
    let reason = if message.stop_reason == StopReason::Aborted { StopReason::Aborted } else { StopReason::Error };
    // The receiver is alive; a send cannot fail.
    let _sent = sender.send(AssistantMessageEvent::Error { reason, error: message }).is_ok();
    EventStream::new(receiver, AbortHandle::new())
}

/// A provider stream whose final message is counted when its terminal event is read.
pub struct MeteredStream {
    inner: EventStream,
    meter: Option<SpendingMeter>,
}

impl std::fmt::Debug for MeteredStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeteredStream").finish_non_exhaustive()
    }
}

impl MeteredStream {
    /// The next event; the terminal one counts its message's cost.
    pub fn next_event(&mut self) -> Option<AssistantMessageEvent> {
        let event = self.inner.next_event()?;
        if let (
            Some(meter),
            AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. },
        ) = (&self.meter, &event)
        {
            meter.count(Some(message.usage.cost.total));
        }
        Some(event)
    }

    /// Drain every event.
    pub fn drain(mut self) -> Vec<AssistantMessageEvent> {
        let mut events = Vec::new();
        while let Some(event) = self.next_event() {
            events.push(event);
        }
        events
    }
}

impl SpendingMeter {
    /// `createSpendingMeter(options)`.
    pub fn new(options: SpendingMeterOptions) -> Self {
        Self { options: Arc::new(options), state: Arc::new(Mutex::new(State { counts: None, failure: None })) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `count(message)`: one response that did not go through `wrap`. `cost_total` is
    /// `message?.usage?.cost?.total`.
    pub fn count(&self, cost_total: Option<f64>) {
        let cost = response_cost_usd(cost_total);
        if cost <= 0.0 {
            return;
        }
        let counts = {
            let mut state = self.lock();
            *state.counts.get_or_insert_with(|| (self.options.counts)().unwrap_or(true))
        };
        if !counts {
            return;
        }
        if let Err(error) = self.options.spending.record(&self.options.owner, cost) {
            self.lock().failure.get_or_insert(error);
        }
    }

    /// `settled()`: the first counting failure, if any.
    pub fn settled(&self) -> Result<(), SpendingDispatchError> {
        self.lock().failure.clone().map_or(Ok(()), Err)
    }

    /// `wrap(streamFn)` applied to one request: refuses after a counting failure, checks the
    /// limit when asked, then streams and counts.
    pub fn send(
        &self,
        model: &Model,
        now: f64,
        stream: impl FnOnce() -> Result<EventStream, String>,
    ) -> Result<MeteredStream, String> {
        self.settled().map_err(|e| e.message)?;
        if self.options.refuse
            && let Some(refusal) = self.options.spending.refusal(&self.options.owner).map_err(|e| e.message)?
        {
            return Ok(MeteredStream {
                inner: terminal_stream(terminal_message(model, StopReason::Error, &refusal, now)),
                meter: None,
            });
        }
        Ok(MeteredStream { inner: stream()?, meter: Some(self.clone()) })
    }
}
