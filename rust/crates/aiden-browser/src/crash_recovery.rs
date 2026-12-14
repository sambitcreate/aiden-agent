//! A crashed page restores itself (`render-process-gone` in `main/services/browser/service.ts`):
//! up to three crashes in 30 seconds each schedule a recovery after 300 ms, 1 s and 2 s; the
//! recovery loads the navigation the crash interrupted (`pendingNavigationUrl`: an initial
//! navigation has no committed entry to reload) or reloads the page. A fourth crash leaves the
//! page for the person to reload. A new navigation or a committed document cancels a pending
//! recovery (`cancelCrashRecovery` on `did-start-navigation` / `did-navigate`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aiden_core::Clock;

/// `tab.state.error` while a recovery is scheduled.
pub const BROWSER_CRASH_RESTORING: &str = "The page crashed. Restoring it…";

/// `` `Page process ${details.reason} repeatedly. Reload to recover.` `` for a renderer that crashed.
pub const BROWSER_CRASH_REPEATED: &str = "Page process crashed repeatedly. Reload to recover.";

/// `case "stop"` on a crashed page: `"The page crashed. Reload to recover."`.
pub const BROWSER_CRASH_RELOAD: &str = "The page crashed. Reload to recover.";

/// The crash window (`Date.now() - time < 30_000`).
const CRASH_WINDOW: Duration = Duration::from_secs(30);

/// `[300, 1000, 2000][tab.crashTimes.length - 1]`.
const RECOVERY_DELAYS_MS: [u64; 3] = [300, 1000, 2000];

#[derive(Debug, Default)]
struct TabCrash {
    /// `tab.crashTimes` on the monotonic clock.
    times: Vec<Duration>,
    /// `tab.crashTimer`: when the recovery runs, and the URL it loads (`None`: reload).
    due: Option<(Duration, Option<String>)>,
    /// `tab.pendingNavigationUrl`: the main-frame navigation started and not yet committed.
    pending_url: Option<String>,
}

/// What a crash left the tab with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrashOutcome {
    /// A recovery is scheduled; the tab shows [`BROWSER_CRASH_RESTORING`].
    Restoring,
    /// Too many crashes: the tab shows [`BROWSER_CRASH_REPEATED`] until the person reloads.
    Repeated,
}

impl CrashOutcome {
    /// The tab's error line.
    pub fn error(&self) -> &'static str {
        match self {
            Self::Restoring => BROWSER_CRASH_RESTORING,
            Self::Repeated => BROWSER_CRASH_REPEATED,
        }
    }
}

/// One due recovery: the tab, and the URL to load (`None`: `wc.reload()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueRecovery {
    /// The crashed tab.
    pub tab_id: String,
    /// `recoveryUrl`.
    pub url: Option<String>,
}

/// Per-tab crash bookkeeping of [`crate::engine::BrowserService`].
pub struct CrashRecovery {
    tabs: Mutex<HashMap<String, TabCrash>>,
    /// `Date.now()` and the timers' clock; tests inject a fake one ([`CrashRecovery::set_clock`]).
    clock: RwLock<Arc<dyn Clock>>,
}

impl Default for CrashRecovery {
    fn default() -> Self {
        Self { tabs: Mutex::new(HashMap::new()), clock: RwLock::new(Arc::new(aiden_core::SystemClock::new())) }
    }
}

impl CrashRecovery {
    /// Replaces the clock the crash window and the recovery timers read (a test's fake clock).
    pub fn set_clock(&self, clock: Arc<dyn Clock>) {
        *self.clock.write().unwrap_or_else(|e| e.into_inner()) = clock;
    }

    fn now(&self) -> Duration {
        self.clock.read().unwrap_or_else(|e| e.into_inner()).monotonic()
    }

    /// `cancelCrashRecovery(tab)` for the person's `stop` and `reload` (and close): the scheduled
    /// recovery never runs. `stop` also drops the pending navigation (`pendingNavigationUrl`).
    pub fn cancel(&self, tab_id: &str, drop_pending: bool) {
        self.with_tab(tab_id, |t| {
            t.due = None;
            if drop_pending {
                t.pending_url = None;
            }
        });
    }

    fn with_tab<T>(&self, tab_id: &str, f: impl FnOnce(&mut TabCrash) -> T) -> T {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        f(tabs.entry(tab_id.to_owned()).or_default())
    }

    /// `did-start-navigation` (main frame, not in place): the navigation in flight, and no
    /// recovery may replace it.
    pub fn navigation_started(&self, tab_id: &str, url: &str) {
        self.with_tab(tab_id, |t| {
            t.pending_url = Some(url.to_owned());
            t.due = None;
        });
    }

    /// NOTE O-browser14: `tab.pendingNavigationUrl`.
    pub fn pending_url(&self, tab_id: &str) -> Option<String> {
        self.with_tab(tab_id, |t| t.pending_url.clone())
    }

    /// NOTE O-browser14: `tab.pendingNavigationUrl = undefined` (the navigation's own request
    /// settled, or its command stopped it), leaving any scheduled recovery alone.
    pub fn clear_pending(&self, tab_id: &str) {
        self.with_tab(tab_id, |t| t.pending_url = None);
    }

    /// NOTE O-browser14: whether `tab_id` has a recovery scheduled (`tab.crashTimer`).
    pub fn scheduled(&self, tab_id: &str) -> bool {
        self.with_tab(tab_id, |t| t.due.is_some())
    }

    /// `did-navigate`: the document committed.
    pub fn committed(&self, tab_id: &str) {
        self.with_tab(tab_id, |t| {
            t.pending_url = None;
            t.due = None;
        });
    }

    /// `render-process-gone` for a crashed page: count it and schedule the recovery.
    pub fn crashed(&self, tab_id: &str) -> CrashOutcome {
        let now = self.now();
        self.with_tab(tab_id, |t| {
            t.due = None;
            t.times.retain(|time| now.saturating_sub(*time) < CRASH_WINDOW);
            t.times.push(now);
            match RECOVERY_DELAYS_MS.get(t.times.len() - 1) {
                Some(delay) => {
                    t.due = Some((now + Duration::from_millis(*delay), t.pending_url.clone()));
                    CrashOutcome::Restoring
                }
                None => CrashOutcome::Repeated,
            }
        })
    }

    /// Whether a recovery waits for its time.
    pub fn pending(&self) -> bool {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).values().any(|t| t.due.is_some())
    }

    /// The recoveries whose time has come, each taken once.
    pub fn take_due(&self) -> Vec<DueRecovery> {
        let now = self.now();
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        let mut due = Vec::new();
        for (tab_id, t) in tabs.iter_mut() {
            if let Some((at, url)) = t.due.take_if(|(at, _)| *at <= now) {
                let _ = at;
                due.push(DueRecovery { tab_id: tab_id.clone(), url });
            }
        }
        due
    }

    /// A closed tab: forget it (`cancelCrashRecovery` on close).
    pub fn forget(&self, tab_id: &str) {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
    }
}
