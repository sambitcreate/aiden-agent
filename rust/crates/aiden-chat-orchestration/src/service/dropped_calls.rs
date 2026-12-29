//! Tool calls whose caller has gone while they still wait for the person.
//!
//! An external agent makes its calls of Aiden's tools over a connection of its own. Once that
//! connection ends nobody waits for the answer, so an approval card that is still open for the
//! call is withdrawn, and one that was about to open does not stay. A tool that already runs
//! finishes: its late result starts the agent's next prompt.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use tokio::sync::Notify;

/// Dropped calls remembered for a gate that has not reached them yet.
const REMEMBERED: usize = 64;

/// The calls of one host whose caller went away.
#[derive(Default)]
pub struct DroppedCalls {
    ids: Mutex<VecDeque<String>>,
    changed: Notify,
}

impl DroppedCalls {
    /// Ends the wait for approval of `tool_call_id`, now or when it begins.
    pub fn drop_call(&self, tool_call_id: &str) {
        {
            let mut ids = super::lock(&self.ids);
            if ids.len() == REMEMBERED {
                ids.pop_front();
            }
            ids.push_back(tool_call_id.to_owned());
        }
        self.changed.notify_waiters();
    }

    async fn dropped(&self, tool_call_id: &str) {
        loop {
            let mut changed = pin!(self.changed.notified());
            changed.as_mut().enable();
            if super::lock(&self.ids).iter().any(|id| id == tool_call_id) {
                return;
            }
            changed.await;
        }
    }
}

/// Runs a call's approval `gate`; `signal` is the gate's own and is cancelled once the call's
/// caller has gone, so the gate withdraws its card as it does at Stop.
pub(super) async fn gate_unless_dropped<T>(
    calls: Option<Arc<DroppedCalls>>,
    tool_call_id: &str,
    signal: &CancelSignal,
    gate: impl Future<Output = T>,
) -> T {
    let Some(calls) = calls else { return gate.await };
    let mut gate = pin!(gate);
    tokio::select! {
        biased;
        () = calls.dropped(tool_call_id) => {
            signal.cancel();
            gate.await
        }
        verdict = &mut gate => verdict,
    }
}
