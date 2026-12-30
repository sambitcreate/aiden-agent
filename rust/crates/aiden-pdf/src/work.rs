//! The time one PDF may take.

use std::cell::Cell;
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};

/// The clock is read once per this many bytes of work.
const CHECK_EVERY_BYTES: usize = 64 * 1024;

/// The PDF took longer than it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfTime;

/// Counts the bytes that were looked at, and stops when the time is over. A thread can't be ended
/// from outside, so every loop over the file goes through here. The [`Lexer`](crate::syntax::Lexer)
/// counts what it reads by itself and gives no more tokens once the time is over, so a lookup in a
/// dictionary can't be forgotten. Whoever acts on what it gave asks [`Work::check`] first.
#[derive(Debug)]
pub(crate) struct Work {
    clock: SystemClock,
    limit: Duration,
    unchecked: Cell<usize>,
    over: Cell<bool>,
}

impl Work {
    pub(crate) fn new(limit: Duration) -> Self {
        // The first call reads the clock.
        Self { clock: SystemClock::new(), limit, unchecked: Cell::new(CHECK_EVERY_BYTES), over: Cell::new(false) }
    }

    pub(crate) fn spend(&self, bytes: usize) -> Result<(), OutOfTime> {
        let unchecked = self.unchecked.get().saturating_add(bytes);
        if unchecked >= CHECK_EVERY_BYTES {
            self.unchecked.set(0);
            // Once over, always over.
            self.over.set(self.over.get() || self.clock.monotonic() >= self.limit);
        } else {
            self.unchecked.set(unchecked);
        }
        self.check()
    }

    /// Whether the time was over when it was last looked at.
    pub(crate) fn check(&self) -> Result<(), OutOfTime> {
        if self.over.get() { Err(OutOfTime) } else { Ok(()) }
    }
}
