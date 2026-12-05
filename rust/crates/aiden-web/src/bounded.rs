//! Run blocking network work on a worker thread, settling at once on a caller stop or on the
//! overall time limit (the `AbortSignal.any([caller, timeout])` pattern).

use std::sync::mpsc;
use std::time::Duration;

use crate::transport::CancelProbe;

/// How a bounded run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bounded<T> {
    /// The work finished (before any stop or timeout was seen).
    Done(T),
    /// The caller stopped; the caller's reason.
    Aborted(String),
    /// The time limit passed.
    TimedOut,
    /// The worker could not run or died.
    Lost,
}

/// Run `work` on a worker thread. The worker is left to finish on its own after a stop or
/// timeout; it must carry its own I/O timeouts so it cannot outlive the limit by much.
pub fn run_bounded<T: Send + 'static>(
    name: &str,
    timeout: Duration,
    cancel: Option<&CancelProbe>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Bounded<T> {
    if let Some(reason) = cancel.and_then(|p| p()) {
        return Bounded::Aborted(reason);
    }
    let (tx, rx) = mpsc::channel();
    if std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            tx.send(work()).ok();
        })
        .is_err()
    {
        return Bounded::Lost;
    }
    let poll = Duration::from_millis(5).min(timeout.max(Duration::from_millis(1)));
    let mut waited = Duration::ZERO;
    loop {
        match rx.recv_timeout(poll) {
            Ok(value) => return Bounded::Done(value),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(reason) = cancel.and_then(|p| p()) {
                    return Bounded::Aborted(reason);
                }
                waited += poll;
                if waited >= timeout {
                    return Bounded::TimedOut;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Bounded::Lost,
        }
    }
}
