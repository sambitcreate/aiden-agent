//! Ports renderer/lib/use-presence.ts (`whenAnimationsSettle`, `usePresence`)
//!
//! Keeps an element mounted while its exit animation plays: `Present → Exiting (until every
//! finite exit animation settles, or its computed end + 50 ms) → Unmounted`. Under Reduce Motion
//! the exit is skipped; presenting again cancels the unmount. Rune's own `Transition` keeps a
//! removed element drawn until its exit settles; this machine is what callers that need to know
//! (`data-presence="exiting"`, layer membership, focus return) read.

/// Slack after the longest animation's computed end before the fallback unmounts anyway.
pub const SETTLE_MARGIN_MS: f64 = 50.0;

/// One animation on the exiting element: its computed end and local time, in ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExitAnimation {
    pub id: u32,
    /// `getComputedTiming().endTime`; infinite loops never hold an exit.
    pub end_ms: f64,
    pub local_ms: f64,
}

/// `whenAnimationsSettle`: waits for every finite animation, or the fallback deadline.
#[derive(Clone, Debug, PartialEq)]
pub struct Settle {
    pending: Vec<u32>,
    deadline_ms: Option<f64>,
    settled: bool,
}

impl Settle {
    /// Starts waiting at `now_ms`. Settles at once with no finite animation or under Reduce
    /// Motion (`reduced`).
    pub fn start(animations: &[ExitAnimation], reduced: bool, now_ms: f64) -> Self {
        let finite: Vec<&ExitAnimation> =
            if reduced { Vec::new() } else { animations.iter().filter(|a| a.end_ms.is_finite()).collect() };
        if finite.is_empty() {
            return Self { pending: Vec::new(), deadline_ms: None, settled: true };
        }
        let remaining = finite.iter().map(|a| a.end_ms - a.local_ms).fold(0.0_f64, f64::max);
        Self {
            pending: finite.iter().map(|a| a.id).collect(),
            deadline_ms: Some(now_ms + remaining + SETTLE_MARGIN_MS),
            settled: false,
        }
    }

    /// One animation's `finished` resolved.
    pub fn finished(&mut self, id: u32) {
        self.pending.retain(|p| *p != id);
        if self.pending.is_empty() {
            self.settled = true;
        }
    }

    /// The clock reached `now_ms`.
    pub fn tick(&mut self, now_ms: f64) {
        if self.deadline_ms.is_some_and(|d| now_ms >= d) {
            self.settled = true;
        }
    }

    /// Whether `done` has run.
    pub fn is_settled(&self) -> bool {
        self.settled
    }
}

/// `usePresence(present)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Presence {
    present: bool,
    retained: bool,
    exit: Option<Settle>,
}

impl Presence {
    /// Mounted iff `present`.
    pub fn new(present: bool) -> Self {
        Self { present, retained: present, exit: None }
    }

    /// `present` changed (or not). `exit_animations` are what the exiting element runs.
    pub fn set_present(&mut self, present: bool, exit_animations: &[ExitAnimation], reduced: bool, now_ms: f64) {
        if present {
            self.present = true;
            self.retained = true;
            self.exit = None;
            return;
        }
        if !self.present {
            return;
        }
        self.present = false;
        if !self.retained {
            return;
        }
        let settle = Settle::start(exit_animations, reduced, now_ms);
        if settle.is_settled() {
            self.retained = false;
        } else {
            self.exit = Some(settle);
        }
    }

    /// One exit animation finished.
    pub fn animation_finished(&mut self, id: u32) {
        if let Some(exit) = &mut self.exit {
            exit.finished(id);
            self.collect();
        }
    }

    /// The clock reached `now_ms`.
    pub fn tick(&mut self, now_ms: f64) {
        if let Some(exit) = &mut self.exit {
            exit.tick(now_ms);
            self.collect();
        }
    }

    fn collect(&mut self) {
        if self.exit.as_ref().is_some_and(Settle::is_settled) {
            self.exit = None;
            self.retained = false;
        }
    }

    /// `rendered`.
    pub fn rendered(&self) -> bool {
        self.present || self.retained
    }

    /// `exiting` (`data-presence="exiting"`).
    pub fn exiting(&self) -> bool {
        !self.present && self.retained
    }
}
