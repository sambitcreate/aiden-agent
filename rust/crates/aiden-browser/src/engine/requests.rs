//! Requests to the browser engine's process whose reply the caller waits for.

use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{BrowserEngineError, SidecarBrowserEngine, SidecarRequest};

impl SidecarBrowserEngine {
    pub(super) fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, BrowserEngineError> {
        self.rpc_within(self.rpc_timeout, method, params)
    }

    /// [`Self::rpc`] with another limit than [`RPC_TIMEOUT`](super::RPC_TIMEOUT).
    pub(super) fn rpc_within(
        &self,
        limit: Duration,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiters = {
            let mut guard =
                self.process.lock().map_err(|_| BrowserEngineError::Protocol("sidecar lock poisoned".to_owned()))?;
            let proc = self.ensure_process(&mut guard)?;
            proc.waiters.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
            let req = SidecarRequest { id, method: method.to_owned(), params };
            let line = serde_json::to_string(&req).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
            if let Err(err) = writeln!(proc.stdin, "{line}").and_then(|()| proc.stdin.flush()) {
                proc.waiters.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                drop(proc.child.kill());
                drop(proc.child.wait());
                *guard = None;
                return Err(BrowserEngineError::ProcessCrashed(err.to_string()));
            }
            Arc::clone(&proc.waiters)
        };
        match rx.recv_timeout(limit) {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(BrowserEngineError::ProcessCrashed(msg))) => {
                self.stop_process();
                Err(BrowserEngineError::ProcessCrashed(msg))
            }
            Ok(Err(other)) => Err(other),
            Err(_) => {
                // Nobody waits any more: a late reply is dropped and the waiter does not linger.
                waiters.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(BrowserEngineError::Timeout(u64::try_from(limit.as_millis()).unwrap_or(u64::MAX)))
            }
        }
    }
}
