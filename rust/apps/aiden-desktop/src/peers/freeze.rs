//! The notice after a paired computer's app had stopped answering for a while
//! (`use-peer-host-sidebar.ts`, the effect over `collectPeerHostFreezeNotices`).

use super::DesktopPeersHost;
use crate::app::{App, ToastKind};

impl DesktopPeersHost {
    /// The pauses not told yet, as a title and a sentence.
    fn untold_freezes(&mut self) -> Vec<(String, String)> {
        if self.cached_statuses.iter().all(|status| status.last_event_loop_stall.is_none()) {
            return Vec::new();
        }
        let now_ms = self.clock.now_ms();
        let notices = self.freezes_told.collect(&self.cached_hosts, &self.cached_statuses, now_ms);
        notices.into_iter().map(|notice| (notice.title, notice.description)).collect()
    }
}

/// Shows each pause once. Returns whether one was shown.
pub(super) fn tell(app: &mut App) -> bool {
    let freezes = app.peers.untold_freezes();
    for (title, description) in &freezes {
        app.toast_now(ToastKind::Warning, title, Some(description));
    }
    !freezes.is_empty()
}
