//! The time one PDF may take.

use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};

/// The clock is read once per this many bytes of work.
const CHECK_EVERY_BYTES: usize = 64 * 1024;

/// The PDF took longer than it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfTime;

/// Counts the bytes that were looked at, and stops when the time is over. A thread can't be ended
/// from outside, so every loop over the file goes through here.
#[derive(Debug)]
pub(crate) struct Work {
    clock: SystemClock,
    limit: Duration,
    unchecked: usize,
}

impl Work {
    pub(crate) fn new(limit: Duration) -> Self {
        // The first call reads the clock.
        Self { clock: SystemClock::new(), limit, unchecked: CHECK_EVERY_BYTES }
    }

    pub(crate) fn spend(&mut self, bytes: usize) -> Result<(), OutOfTime> {
        self.unchecked = self.unchecked.saturating_add(bytes);
        if self.unchecked >= CHECK_EVERY_BYTES {
            self.unchecked = 0;
            if self.clock.monotonic() >= self.limit {
                return Err(OutOfTime);
            }
        }
        Ok(())
    }
}
