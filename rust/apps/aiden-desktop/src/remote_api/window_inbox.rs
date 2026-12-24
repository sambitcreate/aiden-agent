//! Read markers and Inbox triage as a paired device changes them: the window's own stores
//! (`chatReadMarkers` and `chatTriage` are one of each per app in main). A second store over the
//! same file would answer from its own memory, so the window would keep a chat unread that a phone
//! already showed, and the next write from either side would drop the other's.

use std::sync::Arc;

use aiden_chats::triage::{TriagePatch, TriageResult, TriageSnapshot};
use aiden_chats::{ChatReadMarkerStore, ChatTriageStore};
use aiden_remote_server::chats::{SummaryMarkers, SummaryTriage};
use aiden_shared::chat_row_state::ChatReadMarkersSnapshot;

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::app_proposals::WindowTask;

/// The window's stores, which show a device's change in the window too.
#[derive(Clone)]
pub struct WindowInbox {
    pub markers: Arc<ChatReadMarkerStore>,
    pub triage: Arc<ChatTriageStore>,
    pub ui: UiSender,
}

impl WindowInbox {
    fn show(&self, changed: bool) {
        if changed {
            let redraw = WindowTask::from_fn(|app| {
                app.inbox.reload_snapshot();
                app.sync();
            });
            self.ui.send(UiEvent::App(AppEvent::WindowTask(redraw)));
        }
    }
}

impl SummaryMarkers for WindowInbox {
    fn snapshot(&self) -> Result<ChatReadMarkersSnapshot, String> {
        SummaryMarkers::snapshot(self.markers.as_ref())
    }

    fn mark_read(&self, chat_id: &str, through_at: f64, sequence: Option<f64>) -> Result<bool, String> {
        let changed = SummaryMarkers::mark_read(self.markers.as_ref(), chat_id, through_at, sequence)?;
        self.show(changed);
        Ok(changed)
    }

    fn remove(&self, chat_id: &str) -> Result<(), String> {
        SummaryMarkers::remove(self.markers.as_ref(), chat_id)
    }
}

impl SummaryTriage for WindowInbox {
    fn snapshot(&self) -> Result<TriageSnapshot, String> {
        SummaryTriage::snapshot(self.triage.as_ref())
    }

    fn set(&self, chat_id: &str, patch: &TriagePatch, if_revision: Option<f64>) -> Result<TriageResult, String> {
        let result = SummaryTriage::set(self.triage.as_ref(), chat_id, patch, if_revision)?;
        self.show(true);
        Ok(result)
    }

    fn remove(&self, chat_id: &str) -> Result<(), String> {
        SummaryTriage::remove(self.triage.as_ref(), chat_id)
    }

    fn wake(&self, chat_id: &str) -> Result<bool, String> {
        let woke = SummaryTriage::wake(self.triage.as_ref(), chat_id)?;
        self.show(woke);
        Ok(woke)
    }
}
