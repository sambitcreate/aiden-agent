//! Requests to the browser engine's process: every one goes out in the order it was made, and the
//! caller waits for the reply, has another thread wait for it, or lets it go.

use std::io::Write as _;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{BrowserEngineError, PendingWaiters, SidecarBrowserEngine, SidecarProcess, SidecarRequest};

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
        self.send(may_start, limit, method, params)?.wait()
    }

    /// Sends a request after everything sent before it; its reply can be waited for elsewhere.
    pub(super) fn send(
        &self,
        may_start: bool,
        limit: Duration,
        method: &str,
        params: serde_json::Value,
    ) -> Result<PendingReply, BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, reply) = std::sync::mpsc::channel();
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
        let waiters = Arc::clone(&proc.waiters);
        Ok(PendingReply { id, limit, reply, waiters, process: Arc::clone(&self.process) })
    }

    /// Send a request whose reply nobody waits for, in order with every other request, to a
    /// running engine only. A lease release is synchronous in TS (`setBackgroundThrottling`), so
    /// it must not wait behind a page action the engine is still running, and neither must the
    /// person's pointer and keys.
    pub(super) fn notify(&self, method: &str, params: serde_json::Value) -> Result<(), BrowserEngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut guard =
            self.process.lock().map_err(|_| BrowserEngineError::Protocol("sidecar lock poisoned".to_owned()))?;
        let Some(proc) = guard.as_mut() else { return Ok(()) };
        let req = SidecarRequest { id, method: method.to_owned(), params };
        let line = serde_json::to_string(&req).map_err(|e| BrowserEngineError::Protocol(e.to_string()))?;
        writeln!(proc.stdin, "{line}")
            .and_then(|()| proc.stdin.flush())
            .map_err(|err| BrowserEngineError::ProcessCrashed(err.to_string()))
    }

    /// Ends the running process, if any; it was asked to go, so any exit code is a normal end. The
    /// next request may start a new one, unless [`BrowserEngine::shutdown`] closed the engine.
    pub(super) fn stop_process(&self) {
        stop_process_if(&self.process, |_| true);
    }
}

/// A request that was sent and whose reply nobody has taken yet.
pub(super) struct PendingReply {
    id: u64,
    limit: Duration,
    reply: Receiver<Result<serde_json::Value, BrowserEngineError>>,
    waiters: PendingWaiters,
    process: Arc<Mutex<Option<SidecarProcess>>>,
}

impl PendingReply {
    pub(super) fn wait(self) -> Result<serde_json::Value, BrowserEngineError> {
        match self.reply.recv_timeout(self.limit) {
            Ok(Err(BrowserEngineError::ProcessCrashed(msg))) => {
                // Another request may have started a new process meanwhile, which is not to blame.
                stop_process_if(&self.process, |proc| Arc::ptr_eq(&proc.waiters, &self.waiters));
                Err(BrowserEngineError::ProcessCrashed(msg))
            }
            Ok(answer) => answer,
            Err(_) => {
                // Nobody waits any more: a late reply is dropped and the waiter does not linger.
                self.waiters.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
                Err(BrowserEngineError::Timeout(u64::try_from(self.limit.as_millis()).unwrap_or(u64::MAX)))
            }
        }
    }
}

fn stop_process_if(process: &Mutex<Option<SidecarProcess>>, is_it: impl FnOnce(&mut SidecarProcess) -> bool) {
    if let Ok(mut guard) = process.lock()
        && let Some(mut proc) = guard.take_if(is_it)
    {
        // Ask for a clean exit first: the engine closes its tabs, flushes the cookie stores of
        // its on-disk partitions and shuts CEF down. A stuck or crashed engine is killed.
        // Requests count from one, and nobody waits for this one's reply.
        let request = SidecarRequest { id: 0, method: "shutdown".to_owned(), params: serde_json::json!({}) };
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
