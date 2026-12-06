//! Remote settings polling cadence (`renderer/lib/queries.ts` `aidenRemoteSettingsQueryOptions`):
//! - Always-mounted Remote badge (`live = false`): refreshes once per minute (`60_000 ms`) while
//!   the window is visible and focused, and pauses when inactive.
//! - Open Remote popover or Settings → Remote Access (`live = true`): refreshes every `10_000 ms`
//!   with `stale_time = 0`.

/// Polling interval while a live Remote surface (popover or Settings) is open.
pub const AIDEN_REMOTE_LIVE_POLL_MS: u64 = 10_000;
/// Polling interval for the always-mounted Remote badge while the window is active.
pub const AIDEN_REMOTE_IDLE_POLL_MS: u64 = 60_000;

/// Window visibility / focus state (`document.visibilityState` + `document.hasFocus()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowActivity {
    pub visible: bool,
    pub focused: bool,
}

impl WindowActivity {
    pub const fn active() -> Self {
        Self { visible: true, focused: true }
    }

    pub const fn is_active(self) -> bool {
        self.visible && self.focused
    }
}

/// `aidenRemoteSettingsQueryOptions(live)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteSettingsPollOptions {
    pub live: bool,
    pub stale_time_ms: u64,
    pub refetch_on_window_focus: bool,
}

impl RemoteSettingsPollOptions {
    pub const fn new(live: bool) -> Self {
        Self { live, stale_time_ms: if live { 0 } else { AIDEN_REMOTE_IDLE_POLL_MS }, refetch_on_window_focus: true }
    }

    /// `refetchInterval`: returns `Some(ms)` when another poll should be scheduled, `None` when
    /// paused (inactive window on a non-live observer).
    pub const fn refetch_interval_ms(self, activity: WindowActivity) -> Option<u64> {
        if self.live {
            Some(AIDEN_REMOTE_LIVE_POLL_MS)
        } else if activity.is_active() {
            Some(AIDEN_REMOTE_IDLE_POLL_MS)
        } else {
            None
        }
    }
}

/// Drives shared Remote settings polling across one or more mounted observers (mirrors
/// TanStack Query's shared `QueryObserver` over `aidenRemoteSettingsQueryOptions(live)`).
#[derive(Debug, Clone)]
pub struct RemoteSettingsPoller {
    idle_observers: usize,
    live_observers: usize,
    last_fetch_ms: Option<u64>,
    scheduled_at_ms: Option<u64>,
    fetches: usize,
}

impl RemoteSettingsPoller {
    pub const fn new() -> Self {
        Self { idle_observers: 0, live_observers: 0, last_fetch_ms: None, scheduled_at_ms: None, fetches: 0 }
    }

    /// Total snapshots fetched so far.
    pub const fn fetches(&self) -> usize {
        self.fetches
    }

    /// When the next poll is due (epoch ms), or `None` while no observer is polling.
    pub const fn next_due_ms(&self) -> Option<u64> {
        self.scheduled_at_ms
    }

    /// Current effective polling options (any live observer upgrades the shared cadence to live).
    pub const fn effective_options(&self) -> Option<RemoteSettingsPollOptions> {
        if self.live_observers > 0 {
            Some(RemoteSettingsPollOptions::new(true))
        } else if self.idle_observers > 0 {
            Some(RemoteSettingsPollOptions::new(false))
        } else {
            None
        }
    }

    /// Mounts an observer (`live = false` for the sidebar badge, `live = true` for Settings / popover).
    /// Returns `true` if mounting triggered an immediate fetch.
    pub fn mount(&mut self, live: bool, now_ms: u64, activity: WindowActivity) -> bool {
        if live {
            self.live_observers += 1;
        } else {
            self.idle_observers += 1;
        }
        let opts = RemoteSettingsPollOptions::new(live);
        let stale = match self.last_fetch_ms {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= opts.stale_time_ms,
        };
        if stale {
            self.fetch_now(now_ms, activity);
            true
        } else {
            self.reschedule(now_ms, activity);
            false
        }
    }

    /// Unmounts an observer.
    pub fn unmount(&mut self, live: bool, now_ms: u64, activity: WindowActivity) {
        if live {
            self.live_observers = self.live_observers.saturating_sub(1);
        } else {
            self.idle_observers = self.idle_observers.saturating_sub(1);
        }
        if self.effective_options().is_none() {
            self.scheduled_at_ms = None;
        } else {
            self.reschedule(now_ms, activity);
        }
    }

    /// Advances the clock to `now_ms` under `activity`, firing any due poll.
    /// Returns how many snapshots were fetched on this tick.
    pub fn tick(&mut self, now_ms: u64, activity: WindowActivity) -> usize {
        let mut fired = 0;
        while let Some(due) = self.scheduled_at_ms {
            if due > now_ms {
                break;
            }
            self.fetch_now(due, activity);
            fired += 1;
        }
        fired
    }

    fn fetch_now(&mut self, now_ms: u64, activity: WindowActivity) {
        self.fetches += 1;
        self.last_fetch_ms = Some(now_ms);
        self.reschedule(now_ms, activity);
    }

    fn reschedule(&mut self, now_ms: u64, activity: WindowActivity) {
        let interval = self.effective_options().and_then(|opts| opts.refetch_interval_ms(activity));
        self.scheduled_at_ms = interval.map(|ms| now_ms.saturating_add(ms));
    }
}

impl Default for RemoteSettingsPoller {
    fn default() -> Self {
        Self::new()
    }
}
