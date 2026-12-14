//! `SubagentLiveAnnouncer` (`renderer/components/subagent-live-announcer.tsx`): the composed
//! Subagents UI's single polite live region. It is mounted beside the app's panels (not inside one
//! that can turn inert or hidden), debounces the open chat's live run summary through the
//! [`SubagentLiveAnnouncementCoordinator`], and speaks the selected detail's lifecycle sentences
//! ([`subagent_detail_announcement`]) through the same coordinator.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_subagents::wire::SubagentRunSnapshot;
use rune::{El, LiveRegion, el};

use crate::panel_state::{
    SubagentDetailAnnouncementState, SubagentLiveAnnouncementCoordinator, subagent_detail_announcement,
    subagent_snapshot_live_summary, subagent_snapshot_live_summary_is_terminal,
};

/// `data-subagent-live-announcer="true"`.
pub const SUBAGENT_LIVE_ANNOUNCER_KEY: &str = "subagent-live-announcer";

#[derive(Default)]
struct Shared {
    announcement: String,
    now_ms: f64,
    next_timer: u64,
    /// Armed timers by id, with the host time (ms) each one elapses.
    timers: BTreeMap<u64, f64>,
}

/// The announcer's state: the coordinator, its `window.setTimeout` timers on the host clock, the
/// published sentence, and the panel's previous detail state (`previousAnnouncementStateRef`).
pub struct SubagentLiveAnnouncer {
    shared: Rc<RefCell<Shared>>,
    coordinator: SubagentLiveAnnouncementCoordinator,
    previous_detail: Option<SubagentDetailAnnouncementState>,
}

impl Default for SubagentLiveAnnouncer {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SubagentLiveAnnouncer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentLiveAnnouncer").field("announcement", &self.announcement()).finish_non_exhaustive()
    }
}

impl SubagentLiveAnnouncer {
    pub fn new() -> Self {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let publish = {
            let shared = shared.clone();
            move |sentence: String| shared.borrow_mut().announcement = sentence
        };
        let schedule = {
            let shared = shared.clone();
            move |delay_ms: u64| {
                let mut shared = shared.borrow_mut();
                shared.next_timer += 1;
                let id = shared.next_timer;
                let due = shared.now_ms + delay_ms as f64;
                shared.timers.insert(id, due);
                id
            }
        };
        let cancel = {
            let shared = shared.clone();
            move |id: u64| {
                shared.borrow_mut().timers.remove(&id);
            }
        };
        Self {
            shared,
            coordinator: SubagentLiveAnnouncementCoordinator::new(publish, schedule, cancel),
            previous_detail: None,
        }
    }

    /// The sentence the region holds now.
    pub fn announcement(&self) -> String {
        self.shared.borrow().announcement.clone()
    }

    /// One frame: fires elapsed timers, then `coordinator.update(ownerKey, summary, terminal)` for
    /// the owner's live runs and the panel's detail announcement (`active` is whether the panel
    /// is showing, as React's effect returns early while it is not). Returns whether the sentence
    /// changed and when (host ms) the next timer elapses.
    pub fn frame(
        &mut self,
        now_ms: f64,
        owner_key: &str,
        runs: &[SubagentRunSnapshot],
        detail: Option<(bool, Option<SubagentDetailAnnouncementState>)>,
    ) -> (bool, Option<f64>) {
        let before = self.announcement();
        self.shared.borrow_mut().now_ms = now_ms;
        self.fire_elapsed(now_ms);
        let summary = if runs.is_empty() { String::new() } else { subagent_snapshot_live_summary(runs) };
        let terminal = subagent_snapshot_live_summary_is_terminal(runs);
        self.coordinator.update(owner_key, &summary, terminal);
        if let Some((true, next)) = detail {
            let previous = self.previous_detail.take();
            if let Some(message) = subagent_detail_announcement(previous.as_ref(), next.as_ref()) {
                self.coordinator.announce_detail(owner_key, &message);
            }
            self.previous_detail = next;
        }
        let next_due = self.shared.borrow().timers.values().copied().reduce(f64::min);
        (self.announcement() != before, next_due)
    }

    fn fire_elapsed(&mut self, now_ms: f64) {
        loop {
            let due = {
                let shared = self.shared.borrow();
                shared.timers.iter().find(|(_, due)| **due <= now_ms).map(|(id, _)| *id)
            };
            let Some(id) = due else { break };
            self.shared.borrow_mut().timers.remove(&id);
            if self.coordinator.timer() == Some(id) {
                self.coordinator.fire();
            }
        }
    }
}

/// The region: `sr-only`, `role="status"`, `aria-live="polite"`, `aria-atomic`.
pub fn view(announcer: &SubagentLiveAnnouncer) -> El {
    el().key(SUBAGENT_LIVE_ANNOUNCER_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .label(announcer.announcement())
        .w(0.0)
        .h(0.0)
}
