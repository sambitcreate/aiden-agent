//! Requests to the browser engine's process whose reply the caller waits for.

use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{BrowserEngineError, SidecarBrowserEngine, SidecarProcess, SidecarRequest};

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
        self.request(true, limit, method, params)
    }

    /// Sends a request and waits for its reply. Without `may_start` it is about a page that is open, and
    /// an engine that does not run has ended with it.
    pub(super) fn request(
        &self,
        may_start: bool,
        limit: Duration,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiters = {
            let mut guard =
                self.process.lock().map_err(|_| BrowserEngineError::Protocol("sidecar lock poisoned".to_owned()))?;
            if guard.is_none() && !may_start {
                return Err(BrowserEngineError::ProcessCrashed("not running".to_owned()));
            }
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
                // Another request may have started a new process meanwhile, which is not to blame.
                self.stop_process_if(|proc| Arc::ptr_eq(&proc.waiters, &waiters));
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

    /// Ends the running process, if any; it was asked to go, so any exit code is a normal end. The
    /// next request may start a new one, unless [`BrowserEngine::shutdown`] closed the engine.
    pub(super) fn stop_process(&self) {
        self.stop_process_if(|_| true);
    }

    fn stop_process_if(&self, is_it: impl FnOnce(&mut SidecarProcess) -> bool) {
        if let Ok(mut guard) = self.process.lock()
            && let Some(mut proc) = guard.take_if(is_it)
        {
            // Ask for a clean exit first: the engine closes its tabs, flushes the cookie stores of
            // its on-disk partitions and shuts CEF down. A stuck or crashed engine is killed.
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let request = SidecarRequest { id, method: "shutdown".to_owned(), params: serde_json::json!({}) };
            if let Ok(line) = serde_json::to_string(&request)
                && writeln!(proc.stdin, "{line}").and_then(|()| proc.stdin.flush()).is_ok()
            {
                use aiden_core::Clock as _;
                let clock = aiden_core::SystemClock::new();
                while clock.monotonic() < Duration::from_secs(3) {
                    if matches!(proc.child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            }
            drop(proc.child.kill());
            drop(proc.child.wait());
        }
    }
}
