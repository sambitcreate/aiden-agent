//! When the work between Bots is looked at again (`createBotPeerWakeScheduler`).

use std::sync::{Arc, Mutex};

/// Timer port for deterministic wake scheduler testing.
pub trait BotPeerWakeTimers: Send + Sync {
    /// Schedule `callback` to run after `ms` milliseconds, returning a handle.
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64;
    /// Cancel a previously scheduled handle.
    fn clear(&self, handle: u64);
}

/// Options for `BotPeerWakeScheduler`.
pub struct BotPeerWakeSchedulerOptions {
    /// Run one reconcile round; return `Ok(true)` when idle, `Ok(false)` when work is owed.
    pub run: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
    /// Optional error callback.
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Busy re-check cadence (default 2_000 ms).
    pub busy_ms: u64,
    /// Idle safety sweep cadence (default 60_000 ms).
    pub idle_ms: u64,
    /// Timer implementation.
    pub timers: Arc<dyn BotPeerWakeTimers>,
}

struct WakeState {
    active: bool,
    running: bool,
    again: bool,
    /// The round that is due now, and its timer once that is known.
    urgent: Option<(u64, Option<u64>)>,
    rounds: u64,
    follow: Option<u64>,
}

/// Event-driven reconcile wake scheduler (`createBotPeerWakeScheduler`).
#[derive(Clone)]
pub struct BotPeerWakeScheduler {
    opts: Arc<BotPeerWakeSchedulerOptions>,
    state: Arc<Mutex<WakeState>>,
}

impl BotPeerWakeScheduler {
    /// Create a new wake scheduler.
    pub fn new(opts: BotPeerWakeSchedulerOptions) -> Self {
        Self {
            opts: Arc::new(opts),
            state: Arc::new(Mutex::new(WakeState {
                active: false,
                running: false,
                again: false,
                urgent: None,
                rounds: 0,
                follow: None,
            })),
        }
    }

    /// Whether the scheduler is active.
    pub fn active(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active
    }

    /// Start scheduling and trigger an immediate wake.
    pub fn start(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active = true;
        self.wake();
    }

    /// Stop scheduling and cancel any pending timers.
    pub fn stop(&self) {
        let (u, f) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active = false;
            st.again = false;
            (st.urgent.take().and_then(|(_, timer)| timer), st.follow.take())
        };
        if let Some(h) = u {
            self.opts.timers.clear(h);
        }
        if let Some(h) = f {
            self.opts.timers.clear(h);
        }
    }

    /// Trigger an immediate wake (coalesced if a round is currently running).
    pub fn wake(&self) {
        let (round, cancel_follow) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.active {
                return;
            }
            if st.running {
                st.again = true;
                return;
            }
            if st.urgent.is_some() {
                return;
            }
            // Before its timer is set: the round may run, and end, before `set` returns.
            st.rounds += 1;
            st.urgent = Some((st.rounds, None));
            (st.rounds, st.follow.take())
        };
        if let Some(h) = cancel_follow {
            self.opts.timers.clear(h);
        }
        let me = self.clone();
        let handle = self.opts.timers.set(Box::new(move || me.round(round)), 0);
        let stopped = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match st.urgent.as_mut() {
                Some((due, timer)) if *due == round => *timer = Some(handle),
                _ => {}
            }
            !st.active
        };
        if stopped {
            self.opts.timers.clear(handle);
        }
    }

    fn round(&self, round: u64) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.urgent.is_some_and(|(due, _)| due == round) {
                return;
            }
            st.urgent = None;
            st.running = true;
            st.again = false;
        }
        let idle = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.opts.run)())) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                if let Some(ref cb) = self.opts.on_error {
                    cb(e);
                }
                false
            }
            Err(panic_val) => {
                let msg = panic_val
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic_val.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic in peer wake round".to_owned());
                if let Some(ref cb) = self.opts.on_error {
                    cb(msg);
                }
                false
            }
        };
        let (active, again) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            (st.active, st.again)
        };
        if !active {
            return;
        }
        if again {
            self.wake();
            return;
        }
        let delay = if idle { self.opts.idle_ms } else { self.opts.busy_ms };
        let me = self.clone();
        let handle = self.opts.timers.set(
            Box::new(move || {
                me.state.lock().unwrap_or_else(|e| e.into_inner()).follow = None;
                me.wake();
            }),
            delay,
        );
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.active {
            st.follow = Some(handle);
        } else {
            drop(st);
            self.opts.timers.clear(handle);
        }
    }
}
