//! Abort reasons for the shared `tokio_util` cancellation token.
//!
//! TS `AbortController.abort(reason)` stores a reason on the signal, and the subagent tools rethrow
//! it (`throw signal.reason`), so a caller sees the exact error it aborted with. A
//! [`CancellationToken`] carries no reason, so this module adds one without changing the token:
//! [`CancellationReasonExt::cancel_with_reason`] records the reason and then cancels, and
//! [`CancellationReasonExt::abort_reason`] reads it back. Plain `cancel()` keeps working, and its
//! reason is TS's default `AbortError` message, [`DEFAULT_ABORT_REASON`].
//!
//! Reasons live in a process-wide table keyed by token identity (`CancellationToken` is `Eq` +
//! `Hash` by its shared node). The table keeps at most [`MAX_RECORDED_REASONS`] entries, oldest
//! first out, so tokens that are never dropped cannot grow it without bound.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;

/// The message of the `AbortError` a TS `controller.abort()` with no reason stores.
pub const DEFAULT_ABORT_REASON: &str = "This operation was aborted";

/// Most reasons kept at once; the oldest is forgotten first.
pub const MAX_RECORDED_REASONS: usize = 4_096;

#[derive(Default)]
struct ReasonTable {
    reasons: HashMap<CancellationToken, String>,
    order: VecDeque<CancellationToken>,
    /// Live tokens made by [`any_cancellation`], with their sources in order, so reading the
    /// reason of a combined token sees a source abort at once, as `AbortSignal.any` does.
    sources: HashMap<CancellationToken, Vec<CancellationToken>>,
}

static REASONS: LazyLock<Mutex<ReasonTable>> = LazyLock::new(|| Mutex::new(ReasonTable::default()));

/// The abort reason of a cancellation token (TS `signal.reason`).
pub trait CancellationReasonExt {
    /// `controller.abort(reason)`: the first reason wins, and a token that is already cancelled
    /// keeps the reason it has.
    fn cancel_with_reason(&self, reason: impl Into<String>);

    /// `signal.aborted ? signal.reason : undefined`: `None` while the token is live, the recorded
    /// reason once cancelled, or [`DEFAULT_ABORT_REASON`] when it was cancelled without one.
    fn abort_reason(&self) -> Option<String>;
}

impl CancellationReasonExt for CancellationToken {
    fn cancel_with_reason(&self, reason: impl Into<String>) {
        {
            let mut table = REASONS.lock().unwrap_or_else(PoisonError::into_inner);
            table.sources.remove(self);
            if self.is_cancelled() || table.reasons.contains_key(self) {
                return;
            }
            table.reasons.insert(self.clone(), reason.into());
            table.order.push_back(self.clone());
            while table.order.len() > MAX_RECORDED_REASONS {
                if let Some(oldest) = table.order.pop_front() {
                    table.reasons.remove(&oldest);
                }
            }
        }
        self.cancel();
    }

    fn abort_reason(&self) -> Option<String> {
        if !self.is_cancelled() {
            let sources = {
                let table = REASONS.lock().unwrap_or_else(PoisonError::into_inner);
                table.sources.get(self).cloned()?
            };
            let reason = sources.iter().find_map(CancellationReasonExt::abort_reason)?;
            self.cancel_with_reason(reason);
        }
        let table = REASONS.lock().unwrap_or_else(PoisonError::into_inner);
        Some(table.reasons.get(self).cloned().unwrap_or_else(|| DEFAULT_ABORT_REASON.to_owned()))
    }
}

/// `AbortSignal.any(signals)`: a token cancelled as soon as any source is, carrying the reason of
/// the first source that aborted. A source that is already cancelled decides at once.
#[must_use]
pub fn any_cancellation(sources: &[Option<&CancellationToken>]) -> CancellationToken {
    let combined = CancellationToken::new();
    for source in sources.iter().flatten() {
        if let Some(reason) = source.abort_reason() {
            combined.cancel_with_reason(reason);
            return combined;
        }
    }
    REASONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sources
        .insert(combined.clone(), sources.iter().flatten().map(|source| (*source).clone()).collect());
    for source in sources.iter().flatten() {
        let target = combined.clone();
        let source = (*source).clone();
        tokio::spawn(async move {
            tokio::select! {
                () = source.cancelled() => {
                    target.cancel_with_reason(source.abort_reason().unwrap_or_else(|| DEFAULT_ABORT_REASON.to_owned()));
                }
                () = target.cancelled() => {
                    REASONS.lock().unwrap_or_else(PoisonError::into_inner).sources.remove(&target);
                }
            }
        });
    }
    combined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tokens_have_no_reason_and_plain_cancel_reads_as_the_default_abort_error() {
        let token = CancellationToken::new();
        assert_eq!(token.abort_reason(), None);
        token.cancel();
        assert_eq!(token.abort_reason().as_deref(), Some(DEFAULT_ABORT_REASON));
    }

    #[test]
    fn the_first_reason_wins() {
        let token = CancellationToken::new();
        token.cancel_with_reason("first");
        token.cancel_with_reason("second");
        assert_eq!(token.abort_reason().as_deref(), Some("first"));
        let clone = token.clone();
        assert_eq!(clone.abort_reason().as_deref(), Some("first"));
    }

    #[tokio::test]
    async fn any_cancellation_carries_the_first_aborting_source_reason() {
        let a = CancellationToken::new();
        let b = CancellationToken::new();
        let combined = any_cancellation(&[Some(&a), None, Some(&b)]);
        b.cancel_with_reason("b stopped");
        combined.cancelled().await;
        a.cancel_with_reason("a stopped");
        assert_eq!(combined.abort_reason().as_deref(), Some("b stopped"));

        // A source abort is visible on the combined token before any task runs.
        let c = CancellationToken::new();
        let eager = any_cancellation(&[Some(&c)]);
        c.cancel_with_reason("c stopped");
        assert_eq!(eager.abort_reason().as_deref(), Some("c stopped"));
        assert!(eager.is_cancelled());

        let pre = CancellationToken::new();
        pre.cancel_with_reason("already");
        assert_eq!(any_cancellation(&[Some(&a), Some(&pre)]).abort_reason().as_deref(), Some("a stopped"));
    }
}
