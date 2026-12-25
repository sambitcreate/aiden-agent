//! A Bot's turn on a computer it may share, as the tools hold it (`BotComputerLeaseRelease` in
//! `types.ts`).

use std::any::Any;
use std::sync::{Arc, OnceLock};

use tokio::task::JoinHandle;

use crate::bounded_process::CancelToken;

/// Fires when a turn is taken away, and says why.
#[derive(Clone, Default)]
pub struct LeaseSignal {
    token: CancelToken,
    reason: Arc<OnceLock<String>>,
}

impl LeaseSignal {
    pub fn end(&self, reason: &str) {
        // The first reason stands: a turn ends once.
        self.reason.get_or_init(|| reason.to_owned());
        self.token.cancel();
    }

    pub fn token(&self) -> &CancelToken {
        &self.token
    }

    pub fn ended(&self) -> bool {
        self.token.is_cancelled()
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.get().map(String::as_str)
    }
}

/// A turn a tool call holds. Dropping it lets the next Bot in.
pub struct ComputerLease {
    signal: LeaseSignal,
    _turn: Box<dyn Any + Send + Sync>,
}

impl ComputerLease {
    pub fn new(signal: LeaseSignal, turn: impl Any + Send + Sync) -> Self {
        Self { signal, _turn: Box::new(turn) }
    }

    pub fn signal(&self) -> &LeaseSignal {
        &self.signal
    }
}

/// One cancellation from the call's own and its turn's (`combineAbortSignals`).
pub struct CombinedCancel {
    token: Option<CancelToken>,
    forward: Option<JoinHandle<()>>,
}

impl CombinedCancel {
    pub fn new(call: Option<&CancelToken>, lease: Option<&LeaseSignal>) -> Self {
        let (call, lease) = match (call, lease) {
            (Some(call), Some(lease)) => (call.clone(), lease.token().clone()),
            (call, lease) => {
                let token = call.cloned().or_else(|| lease.map(|lease| lease.token().clone()));
                return Self { token, forward: None };
            }
        };
        let token = CancelToken::new();
        if call.is_cancelled() || lease.is_cancelled() {
            token.cancel();
            return Self { token: Some(token), forward: None };
        }
        let combined = token.clone();
        let forward = tokio::spawn(async move {
            tokio::select! {
                () = call.cancelled() => {}
                () = lease.cancelled() => {}
            }
            combined.cancel();
        });
        Self { token: Some(token), forward: Some(forward) }
    }

    pub fn token(&self) -> Option<CancelToken> {
        self.token.clone()
    }
}

impl Drop for CombinedCancel {
    fn drop(&mut self) {
        if let Some(forward) = self.forward.take() {
            forward.abort();
        }
    }
}
