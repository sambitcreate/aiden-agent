//! NOTE O-browser14: the per-tab navigation bookkeeping `service.ts` keeps on its `LiveTab`
//! while observing the guest (`observe` and the session's `webRequest` listeners), driven here by
//! the engine's ordered [`crate::engine::EngineNavEvent`]s:
//!
//! - `navigationSupersededCrash`: a navigation that started on a crashed renderer supersedes the
//!   crash notification that is still queued for it (`render-process-gone` arrives later);
//! - `pendingNavigationRequest`: the main-frame request of the pending navigation, so only that
//!   request's own terminal signal (a 204/205 answer, or an error while the renderer lives)
//!   settles the crash recovery target;
//! - `navigationSequence` and `navigationCommand`: which native start belongs to the person's or
//!   the agent's navigate command, so a command that times out stops only its own navigation.
//!
//! `tab.pendingNavigationUrl` and the recovery timer stay in [`crate::crash_recovery`].

use std::collections::HashMap;
use std::sync::Mutex;

/// `tab.navigationCommand`: the navigate command in flight and the native start it owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationCommand {
    /// Identifies this command (the TS object identity).
    pub id: u64,
    /// The URL the command loads.
    pub url: String,
    /// `tab.queue.epoch` when the command started.
    pub epoch: u64,
    /// The `navigationSequence` of the native start that matched the command.
    pub sequence: Option<u64>,
}

#[derive(Debug, Default)]
struct TabNavigation {
    superseded_crash: bool,
    pending_request: Option<(u64, u64)>,
    sequence: u64,
    command: Option<NavigationCommand>,
    committed: u64,
}

/// What a `did-start-navigation` changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOutcome {
    /// The tab's new `navigationSequence`.
    pub sequence: u64,
}

/// Per-tab navigation bookkeeping of [`crate::engine::BrowserService`].
#[derive(Debug, Default)]
pub struct NavigationTracker {
    tabs: Mutex<HashMap<String, TabNavigation>>,
    next_command: std::sync::atomic::AtomicU64,
}

impl NavigationTracker {
    fn with<T>(&self, tab_id: &str, f: impl FnOnce(&mut TabNavigation) -> T) -> T {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        f(tabs.entry(tab_id.to_owned()).or_default())
    }

    /// `will-navigate`: a page-initiated start is never the pending `loadURL` command.
    pub fn renderer_started(&self, tab_id: &str) {
        self.with(tab_id, |t| t.command = None);
    }

    /// `did-start-navigation` (main frame, not in place). `crashed` is `wc.isCrashed()` then.
    pub fn started(&self, tab_id: &str, url: &str, crashed: bool, epoch: u64) -> StartOutcome {
        self.with(tab_id, |t| {
            // "Capture native state before Electron delivers its queued crash event."
            t.superseded_crash = crashed;
            t.pending_request = None;
            t.sequence += 1;
            let sequence = t.sequence;
            match t.command.as_mut() {
                Some(command) if command.sequence.is_none() && command.url == url && command.epoch == epoch => {
                    command.sequence = Some(sequence);
                }
                _ => t.command = None,
            }
            StartOutcome { sequence }
        })
    }

    /// `onBeforeRequest` for the main frame: the pending navigation's own request, once.
    pub fn request_started(&self, tab_id: &str, id: u64, url: &str, pending_url: Option<&str>) {
        self.with(tab_id, |t| {
            if pending_url == Some(url) && t.pending_request.is_none() {
                t.pending_request = Some((id, t.sequence));
            }
        });
    }

    /// `finishNavigationRequest(details, answered)`: whether this request's terminal signal
    /// settles the recovery target. "Process death also aborts requests, so a request error
    /// preserves the recovery target of a dead renderer. A server answer is never caused by
    /// process death, so it settles the target whatever the renderer's state."
    pub fn request_finished(&self, tab_id: &str, id: u64, answered: bool, crashed: bool, live: bool) -> bool {
        self.with(tab_id, |t| {
            let owns = t.pending_request.is_some_and(|(request, sequence)| request == id && sequence == t.sequence);
            if !owns || (!answered && (crashed || !live)) {
                return false;
            }
            t.pending_request = None;
            true
        })
    }

    /// `frame-created` for the main frame: "Renderer recreation resets ownership."
    pub fn renderer_created(&self, tab_id: &str) {
        self.with(tab_id, |t| t.superseded_crash = false);
    }

    /// `did-navigate`.
    pub fn committed(&self, tab_id: &str) {
        self.with(tab_id, |t| {
            t.superseded_crash = false;
            t.committed += 1;
        });
    }

    /// NOTE Gate-rest2: `did-navigate-in-page`: `tab.committedNavigation += 1` (a same-document
    /// navigation never touches the crash ownership).
    pub fn committed_in_page(&self, tab_id: &str) {
        self.with(tab_id, |t| t.committed += 1);
    }

    /// `render-process-gone`: whether the crash belongs to the current document. "The navigation
    /// that began after native process death supersedes that crash."
    pub fn crash_is_current(&self, tab_id: &str, crashed: bool) -> bool {
        self.with(tab_id, |t| crashed && !t.superseded_crash)
    }

    /// The crash ended the command (`tab.navigationCommand = undefined`).
    pub fn crashed(&self, tab_id: &str) {
        self.with(tab_id, |t| t.command = None);
    }

    /// `tab.committedNavigation`.
    pub fn committed_count(&self, tab_id: &str) -> u64 {
        self.with(tab_id, |t| t.committed)
    }

    /// A navigate command starts: `tab.navigationCommand = { url, epoch }`.
    pub fn begin_command(&self, tab_id: &str, url: &str, epoch: u64) -> u64 {
        let id = self.next_command.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        self.with(tab_id, |t| {
            t.command = Some(NavigationCommand { id, url: url.to_owned(), epoch, sequence: None });
        });
        id
    }

    /// The command failed: does it still own the tab's current native navigation (`tab.
    /// navigationCommand === navigation && navigation.sequence !== undefined &&
    /// tab.navigationSequence === navigation.sequence && tab.queue.epoch === navigation.epoch`)?
    /// When it does, the pending request is dropped as TS does before `wc.stop()`.
    pub fn command_owns_navigation(&self, tab_id: &str, id: u64, epoch: u64) -> bool {
        self.with(tab_id, |t| {
            let owns =
                t.command.as_ref().is_some_and(|c| c.id == id && c.sequence == Some(t.sequence) && c.epoch == epoch);
            if owns {
                t.pending_request = None;
            }
            owns
        })
    }

    /// `finally { if (tab.navigationCommand === navigation) tab.navigationCommand = undefined; }`
    pub fn end_command(&self, tab_id: &str, id: u64) {
        self.with(tab_id, |t| {
            if t.command.as_ref().is_some_and(|c| c.id == id) {
                t.command = None;
            }
        });
    }

    /// A closed tab.
    pub fn forget(&self, tab_id: &str) {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).remove(tab_id);
    }
}
