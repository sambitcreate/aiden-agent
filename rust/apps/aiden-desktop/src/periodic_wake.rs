//! Fixed-period `poll` wakes that do not chain into a per-frame loop.
//!
//! Rune keeps every `Tx::wake_after` as its own deadline (only an exactly equal deadline is
//! merged). A poll that asks for "250 ms from now" each time it runs therefore leaves a new
//! deadline behind on every poll. While something else makes the app poll every frame (a reply
//! streaming), those requests pile up one frame apart; when the activity ends, each deadline that
//! comes due polls again, and that poll asks for another 250 ms, so the staggered deadlines keep
//! renewing each other and the window polls and draws at 60 Hz for as long as the condition
//! holds (a toast on screen, a retry countdown), idle or not. React's interval timers have no
//! such pile-up: one `setInterval` is one timer.
//!
//! [`PeriodicWakes::ask`] asks for a period's wake only when the one it asked for last has
//! already come due, so a periodic source holds at most one pending deadline.

use std::collections::HashMap;
use std::time::Duration;

/// The deadline (seconds on [`rune::Tx::clock`]) each periodic source last asked for.
#[derive(Debug, Default, Clone)]
pub struct PeriodicWakes {
    pending: HashMap<&'static str, f64>,
}

impl PeriodicWakes {
    /// Wakes `poll` about `period` from now for `source`, unless `source`'s previous wake is still
    /// to come (that wake polls, and the poll asks again). Returns whether a wake was asked for.
    pub fn ask(&mut self, tx: &mut rune::Tx, source: &'static str, period: Duration) -> bool {
        let now = tx.clock();
        if self.pending.get(source).is_some_and(|due| *due > now) {
            return false;
        }
        self.pending.insert(source, now + period.as_secs_f64());
        tx.wake_after(period);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: Duration = Duration::from_millis(250);

    fn wakes(tx: &rune::Tx) -> String {
        let dbg = format!("{tx:?}");
        let start = dbg.find("wakes: [").map_or(0, |i| i + "wakes: [".len());
        dbg[start..].split(']').next().unwrap_or_default().to_owned()
    }

    #[test]
    fn a_source_holds_one_pending_wake_until_it_comes_due() {
        let mut periodic = PeriodicWakes::default();
        let mut tx = rune::Tx::default();
        assert!(periodic.ask(&mut tx, "toasts", PERIOD), "the first ask wakes");
        assert_eq!(wakes(&tx), "250ms");
        for _ in 0..10 {
            assert!(!periodic.ask(&mut tx, "toasts", PERIOD), "a poll before the wake asks for nothing more");
        }
        assert_eq!(wakes(&tx), "250ms", "one deadline, not one per poll");
    }

    #[test]
    fn sources_are_independent() {
        let mut periodic = PeriodicWakes::default();
        let mut tx = rune::Tx::default();
        assert!(periodic.ask(&mut tx, "toasts", PERIOD));
        assert!(periodic.ask(&mut tx, "retry", PERIOD), "another source still asks");
        assert_eq!(wakes(&tx), "250ms, 250ms");
    }
}
