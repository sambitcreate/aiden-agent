//! Sync cancellation signal used by capability catalog and inventory ports.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use crate::capability::shared::{CapResult, CapabilityError};

/// A cloneable abort signal mirroring the TS `AbortSignal` subset used by catalog reads.
#[derive(Clone, Default)]
pub struct BotAbortSignal {
    aborted: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    parents: Arc<Vec<BotAbortSignal>>,
    deadline: Option<Arc<Deadline>>,
}

struct Deadline {
    clock: SystemClock,
    at: Duration,
}

impl BotAbortSignal {
    /// A fresh unaborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Combine multiple signals (`AbortSignal.any`), firing whenever any input aborts.
    pub fn any(signals: &[Self]) -> Self {
        Self {
            aborted: Arc::new(AtomicBool::new(false)),
            reason: Arc::new(Mutex::new(None)),
            parents: Arc::new(signals.to_vec()),
            deadline: None,
        }
    }

    /// A signal that aborts itself once `limit` has passed (`AbortSignal.timeout`).
    pub fn timeout(limit: Duration) -> Self {
        let clock = SystemClock::new();
        let at = clock.monotonic().saturating_add(limit);
        Self { deadline: Some(Arc::new(Deadline { clock, at })), ..Self::default() }
    }

    fn expired(&self) -> bool {
        self.deadline.as_ref().is_some_and(|deadline| deadline.clock.monotonic() >= deadline.at)
    }

    /// Whether the signal (or any combined parent signal) is aborted.
    pub fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst) || self.expired() || self.parents.iter().any(Self::aborted)
    }

    /// The abort reason message.
    pub fn reason(&self) -> String {
        if self.aborted.load(Ordering::SeqCst) {
            return self
                .reason
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .unwrap_or_else(|| "Bot capability catalog request was cancelled.".to_owned());
        }
        if self.expired() {
            return "The operation was aborted due to timeout".to_owned();
        }
        for p in self.parents.iter() {
            if p.aborted() {
                return p.reason();
            }
        }
        "Bot capability catalog request was cancelled.".to_owned()
    }

    /// Abort with a reason message.
    pub fn abort(&self, reason: impl Into<String>) {
        if !self.aborted.swap(true, Ordering::SeqCst) {
            *self.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason.into());
        }
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> CapResult<()> {
        if self.aborted() {
            return Err(CapabilityError::Message(self.reason()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_combined_signal_aborts_when_its_time_limit_passes() {
        let stop = BotAbortSignal::new();
        let waiting = BotAbortSignal::any(&[stop.clone(), BotAbortSignal::timeout(Duration::from_secs(3600))]);
        assert!(!waiting.aborted());
        stop.abort("disposed");
        assert_eq!((waiting.aborted(), waiting.reason()), (true, "disposed".to_owned()));
        let late = BotAbortSignal::any(&[BotAbortSignal::new(), BotAbortSignal::timeout(Duration::ZERO)]);
        assert!(late.aborted());
        assert!(late.check().is_err());
    }
}
