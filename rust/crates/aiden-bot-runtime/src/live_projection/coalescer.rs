//! Holds a Bot's live text and activity for a short window, so a burst of updates becomes one event
//! (`main/services/bot-runtime/live-stream-coalescer.ts`).
//!
//! An update is held before it gets a sequence number: a newer value replaces a waiting one without
//! leaving a gap. The owner sends what is held before any other event, and right away when the text
//! or the activity is cleared, so nothing arrives out of order and no turn ends late.
//!
//! The owner keeps the clock: [`Hold::Wait`] says when to come back with
//! [`LiveUpdateCoalescer::take_due`].

use std::time::Duration;

/// `BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS`.
pub const BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS: u64 = 40;

/// An update waiting for its sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldUpdate<P, A> {
    Partial(P),
    Activity(A),
}

/// What the owner does after handing over an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a held update is only sent by its owner"]
pub enum Hold {
    /// Send what is held now.
    Send,
    /// A window opened: call `take_due(window)` once `after` has passed.
    Wait { window: u64, after: Duration },
    /// The window that is already open covers it.
    Held,
}

/// `BotLiveEventCoalescer`: at most one text and one activity, in the order they first arrived.
#[derive(Debug)]
pub struct LiveUpdateCoalescer<P, A> {
    length: Duration,
    held: Vec<HeldUpdate<P, A>>,
    /// Which window is or was last open; one that was sent early is never due.
    window: u64,
    open: bool,
}

impl<P, A> LiveUpdateCoalescer<P, A> {
    /// A window of `window_ms`; 0 sends every update at once.
    pub fn new(window_ms: u64) -> Self {
        Self { length: Duration::from_millis(window_ms), held: Vec::new(), window: 0, open: false }
    }

    /// `pendingPartial`: the text that waits, if one does.
    pub fn held_partial(&self) -> Option<&P> {
        self.held.iter().find_map(|update| match update {
            HeldUpdate::Partial(value) => Some(value),
            HeldUpdate::Activity(_) => None,
        })
    }

    /// `pendingActivity`: the activity that waits, if one does.
    pub fn held_activity(&self) -> Option<&A> {
        self.held.iter().find_map(|update| match update {
            HeldUpdate::Activity(value) => Some(value),
            HeldUpdate::Partial(_) => None,
        })
    }

    /// `stagePartial`.
    pub fn hold_partial(&mut self, value: P, send_now: bool) -> Hold {
        self.hold(HeldUpdate::Partial(value), send_now)
    }

    /// `stageActivity`.
    pub fn hold_activity(&mut self, value: A, send_now: bool) -> Hold {
        self.hold(HeldUpdate::Activity(value), send_now)
    }

    fn hold(&mut self, update: HeldUpdate<P, A>, send_now: bool) -> Hold {
        let kind = std::mem::discriminant(&update);
        match self.held.iter_mut().find(|held| std::mem::discriminant(*held) == kind) {
            Some(held) => *held = update,
            None => self.held.push(update),
        }
        if send_now || self.length.is_zero() {
            return Hold::Send;
        }
        if self.open {
            return Hold::Held;
        }
        self.open = true;
        self.window += 1;
        Hold::Wait { window: self.window, after: self.length }
    }

    /// `flush`: everything held, oldest first. Its window is over.
    pub fn take(&mut self) -> Vec<HeldUpdate<P, A>> {
        self.open = false;
        std::mem::take(&mut self.held)
    }

    /// What `window` still holds when its time is up: nothing if it was sent before.
    pub fn take_due(&mut self, window: u64) -> Vec<HeldUpdate<P, A>> {
        if self.open && self.window == window { self.take() } else { Vec::new() }
    }

    /// `clear`: drop what is held (stop, close).
    pub fn clear(&mut self) {
        self.open = false;
        self.held.clear();
    }
}
