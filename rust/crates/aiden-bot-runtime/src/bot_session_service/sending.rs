//! Ending an input that is not accepted yet. Main passes no signal to what it waits for
//! (`main/services/bot-runtime/bot-session-service.ts` `send`).

use std::future::Future;
use std::time::Duration;

use super::{BotSessionErrorReason, BotSessionFailure, BotSessionService, ServiceInner, lock};
use crate::error::BotSignal;
use crate::harness_host::SessionSlot;

/// What `work` ends with, unless the person stops the Bot first.
pub(super) async fn unless_stopped<T>(
    stop: &BotSignal,
    work: impl Future<Output = Result<T, BotSessionFailure>>,
) -> Result<T, BotSessionFailure> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(BotSessionFailure::with(BotSessionErrorReason::Unavailable, SEND_STOPPED)),
        done = work => done,
    }
}

/// How long a pause waits for messages that are being handed over.
const SENDS_END: Duration = Duration::from_secs(2);

/// Why an input was refused when the person stopped the Bot before it was accepted.
pub const SEND_STOPPED: &str = "You stopped this message before it was sent.";

impl ServiceInner {
    /// What stops an input of this conversation that is not accepted yet: a Stop there, or its `own`.
    pub(super) fn stops_sending(&self, slot: &SessionSlot, own: Option<BotSignal>) -> BotSignal {
        let stop = lock(&self.sending).entry(slot.clone()).or_default().clone();
        own.map_or(stop.clone(), |own| BotSignal::any(&[stop, own]))
    }

    /// Waits until each routine message that was on its way is either refused or a run a pause can end.
    pub(super) async fn let_routine_sends_end(&self, bot_id: &str) {
        let slots: Vec<SessionSlot> =
            lock(&self.lanes).keys().filter(|slot| slot.bot_id() == bot_id && !slot.is_main()).cloned().collect();
        let ended = async {
            for slot in &slots {
                drop(self.lane(slot).await);
            }
        };
        let _ = tokio::time::timeout(SENDS_END, ended).await;
    }
}

impl BotSessionService {
    /// What stops an input from now until the Bot has it: a Stop there, or the input's `own`. A caller
    /// with work of its own before the send takes it first, and gives it to the send as the input's stop.
    pub fn sending_stop(&self, slot: &SessionSlot, own: Option<BotSignal>) -> BotSignal {
        self.inner.stops_sending(slot, own)
    }

    /// Does `work` for an input that is about to be sent to `slot`. A Stop there or the input's own `stop` ends
    /// it as they end the send.
    ///
    /// # Errors
    /// What `work` fails with, or [`SEND_STOPPED`].
    pub async fn before_sending<T>(
        &self,
        slot: &SessionSlot,
        stop: Option<BotSignal>,
        work: impl Future<Output = Result<T, BotSessionFailure>>,
    ) -> Result<T, BotSessionFailure> {
        unless_stopped(&self.inner.stops_sending(slot, stop), work).await
    }

    /// Waits for what a claim in this conversation reads, for a caller that claims before it sends. A Stop
    /// there or `stop` ends the wait.
    ///
    /// # Errors
    /// Why the Bot can't take the input, or [`SEND_STOPPED`].
    pub async fn prepare_claim(
        &self,
        slot: &SessionSlot,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        let Some(execution) = self.inner.hooks.execution.clone() else { return Ok(()) };
        let stop = self.inner.stops_sending(slot, Some(stop));
        execution.prepare(slot.bot_id(), connector_server_id, stop).await
    }
}
