//! What the listeners of a workspace's component boards hear, and when.

use std::sync::{Arc, PoisonError};

use super::{DesignBoardServers, DesignBoardSnapshot};

impl DesignBoardServers {
    pub(super) fn emit(&self, workspace_id: &str) {
        self.statuses.send(
            || {
                let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                Self::snapshot_from_guard(&guard, workspace_id)
            },
            |snapshot| {
                let listeners: Vec<Arc<dyn Fn(DesignBoardSnapshot) + Send + Sync>> =
                    self.state.lock().map(|g| g.listeners.values().cloned().collect()).unwrap_or_default();
                for listener in listeners {
                    listener(snapshot.clone());
                }
            },
        );
    }
}
