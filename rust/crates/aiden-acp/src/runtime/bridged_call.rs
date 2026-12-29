//! How a bridged tool call ends without Pi's answer (`onAbort` and `cancelTools` in `runtime.ts`).

use std::sync::Arc;

use super::{AcpHarnessRuntime, Binding, BindingMutable};
use crate::mcp_bridge::McpCallToolResult;

/// One bridged call while the agent waits for its answer. Dropped without one, the agent has gone.
pub(super) struct BridgedCall<'a> {
    pub(super) runtime: &'a Arc<AcpHarnessRuntime>,
    pub(super) binding: &'a Arc<Binding>,
    pub(super) id: String,
}

impl Drop for BridgedCall<'_> {
    fn drop(&mut self) {
        let (pending, turn, host) = {
            let mut st = self.binding.state.lock().unwrap_or_else(|e| e.into_inner());
            // An answered call, or one that ran out of time, has left the list.
            let Some(pending) = st.pending_tools.shift_remove(&self.id) else { return };
            (pending, st.turn.clone(), st.host.clone())
        };
        if let Some(timeout) = pending.timeout_handle {
            timeout.abort();
        }
        if !pending.announced {
            return;
        }
        if let Some(host) = host {
            host.bridged_call_dropped(&self.id);
        }
        // Pi already has this call. End the agent's turn now, so the next generation starts a clean
        // prompt instead of waiting behind a turn whose client has gone. (No task can start, and
        // none is needed, while the app itself goes down.)
        if let Some(turn) = turn
            && tokio::runtime::Handle::try_current().is_ok()
        {
            self.runtime.request_cancel(self.binding, &turn);
        }
    }
}

/// Ends every bridged call that still waits, telling the agent `reason`.
pub(super) fn cancel_tools_locked(st: &mut BindingMutable, reason: &str) {
    if let Some(h) = st.tool_batch_handle.take() {
        h.abort();
    }
    for (id, mut pending) in st.pending_tools.drain(..) {
        if let Some(host) = st.host.as_ref().filter(|_| pending.announced) {
            host.bridged_call_dropped(&id);
        }
        if let Some(h) = pending.timeout_handle.take() {
            h.abort();
        }
        if let Some(tx) = pending.resolve.take() {
            drop(tx.send(McpCallToolResult::error(reason)));
        }
    }
}
