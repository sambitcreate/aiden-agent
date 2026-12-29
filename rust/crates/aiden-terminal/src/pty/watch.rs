//! When a tab's foreground program is read (`foregroundTimer` in main/services/terminal.ts).
//! Reading it runs `ps`, so a window nobody looks at has it read only when someone types.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::FOREGROUND_POLL_MS;

#[derive(Debug, Default)]
struct State {
    /// The window is the active one.
    active: bool,
    /// Read now, whatever the interval says.
    due: bool,
    /// The shell exited. One more turn lets its thread see that.
    exited: bool,
    ended: bool,
}

#[derive(Debug, Default)]
pub(super) struct ForegroundWatch {
    state: Mutex<State>,
    changed: Condvar,
}

impl ForegroundWatch {
    pub(super) fn new(active: bool) -> Self {
        Self { state: Mutex::new(State { active, ..State::default() }), changed: Condvar::new() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.changed.notify_all();
    }

    /// The window became active, which reads at once, or stopped being it.
    pub(super) fn set_active(&self, active: bool) {
        self.change(|state| {
            if state.active != active {
                (state.active, state.due) = (active, active);
            }
        });
    }

    pub(super) fn is_active(&self) -> bool {
        self.state().active
    }

    /// Someone typed. With the interval off that is worth one reading.
    pub(super) fn typed(&self) {
        self.change(|state| state.due |= !state.active);
    }

    pub(super) fn shell_exited(&self) {
        self.change(|state| state.exited = true);
    }

    /// The session is gone.
    pub(super) fn end(&self) {
        self.change(|state| state.ended = true);
    }

    /// Waits for the next reading. `false` when the session is gone.
    pub(super) fn next(&self) -> bool {
        let mut state = self.state();
        loop {
            if state.ended {
                return false;
            }
            if std::mem::take(&mut state.due) {
                return true;
            }
            if state.active || state.exited {
                let interval = Duration::from_millis(FOREGROUND_POLL_MS);
                let goes_on = |state: &mut State| (state.active || state.exited) && !state.due && !state.ended;
                let (after, wait) =
                    self.changed.wait_timeout_while(state, interval, goes_on).unwrap_or_else(PoisonError::into_inner);
                state = after;
                if wait.timed_out() {
                    return true;
                }
            } else {
                let paused = |state: &mut State| !state.active && !state.exited && !state.due && !state.ended;
                state = self.changed.wait_while(state, paused).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Waits up to `limit`. Whether the session is gone.
    pub(super) fn ends_within(&self, limit: Duration) -> bool {
        let (state, _) = self
            .changed
            .wait_timeout_while(self.state(), limit, |state| !state.ended)
            .unwrap_or_else(PoisonError::into_inner);
        state.ended
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};

    use super::*;

    const SOON: Duration = Duration::from_millis(FOREGROUND_POLL_MS / 2);
    const TWO_INTERVALS: Duration = Duration::from_millis(FOREGROUND_POLL_MS * 2 + FOREGROUND_POLL_MS / 2);

    /// Every turn `watch` gives, until it ends.
    fn readings(watch: &Arc<ForegroundWatch>) -> Receiver<()> {
        let (read, readings) = channel();
        let watch = Arc::clone(watch);
        std::thread::spawn(move || {
            while watch.next() {
                read.send(()).ok();
            }
        });
        readings
    }

    #[test]
    fn a_background_window_is_read_for_only_when_someone_types() {
        let watch = Arc::new(ForegroundWatch::new(false));
        let readings = readings(&watch);
        assert!(readings.recv_timeout(TWO_INTERVALS).is_err(), "nobody looks");
        watch.typed();
        assert!(readings.recv_timeout(SOON).is_ok(), "typing reads at once");
        assert!(readings.recv_timeout(TWO_INTERVALS).is_err(), "and only once");

        watch.set_active(true);
        assert!(readings.recv_timeout(SOON).is_ok(), "coming back reads at once");
        assert!(readings.recv_timeout(TWO_INTERVALS).is_ok(), "and then at every interval");
        watch.set_active(false);
        while readings.recv_timeout(SOON).is_ok() {}
        assert!(readings.recv_timeout(TWO_INTERVALS).is_err());

        watch.shell_exited();
        assert!(readings.recv_timeout(TWO_INTERVALS).is_ok(), "its thread learns that the shell went");
        watch.end();
        assert_eq!(readings.iter().count(), 0);
    }

    #[test]
    fn typing_in_the_active_window_does_not_put_the_readings_off() {
        let watch = Arc::new(ForegroundWatch::new(true));
        let readings = readings(&watch);
        for _ in 0..12 {
            watch.typed();
            watch.set_active(true);
            assert!(!watch.ends_within(Duration::from_millis(FOREGROUND_POLL_MS / 10)));
        }
        assert_eq!(readings.try_iter().count(), 1, "one interval went by");
        watch.end();
    }
}
