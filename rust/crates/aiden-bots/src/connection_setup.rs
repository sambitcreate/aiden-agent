//! Window targeting for a Bot connection's setup dialog: `main/services/bot-connection-setup-core.ts`.

use aiden_json::Value;

/// An open window that can show the setup dialog.
pub trait ConnectionSetupWindow: Send + Sync {
    /// The window id.
    fn id(&self) -> i64;
    /// Whether the window was destroyed.
    fn is_destroyed(&self) -> bool;
    /// Whether the window is focused.
    fn is_focused(&self) -> bool;
    /// Send an IPC message to the window.
    fn send(&self, channel: &str, payload: &Value);
}

/// The open windows and their focus order.
pub trait ConnectionSetupWindows {
    /// Every open window, in creation order.
    fn all(&self) -> Vec<std::sync::Arc<dyn ConnectionSetupWindow>>;
    /// Ids of windows that gained focus, most recent last.
    fn focus_history(&self) -> Vec<i64>;
}

/// The window that should show setup now, or `None` when no window is open.
pub fn connection_setup_target(
    windows: &dyn ConnectionSetupWindows,
) -> Option<std::sync::Arc<dyn ConnectionSetupWindow>> {
    let open: Vec<_> = windows.all().into_iter().filter(|window| !window.is_destroyed()).collect();
    if let Some(focused) = open.iter().find(|window| window.is_focused()) {
        return Some(focused.clone());
    }
    let history = windows.focus_history();
    for id in history.iter().rev() {
        if let Some(found) = open.iter().find(|window| window.id() == *id) {
            return Some(found.clone());
        }
    }
    open.last().cloned()
}

/// Records focus changes in a bounded most-recent-last list.
#[derive(Debug, Clone)]
pub struct FocusHistory {
    ids: Vec<i64>,
    limit: usize,
}

impl Default for FocusHistory {
    fn default() -> Self {
        Self::new(32)
    }
}

impl FocusHistory {
    /// A history bounded to `limit` ids (default 32).
    pub fn new(limit: usize) -> Self {
        Self { ids: Vec::new(), limit }
    }

    /// Record a window gaining focus.
    pub fn focused(&mut self, id: i64) {
        if let Some(index) = self.ids.iter().position(|entry| *entry == id) {
            self.ids.remove(index);
        }
        self.ids.push(id);
        if self.ids.len() > self.limit {
            self.ids.remove(0);
        }
    }

    /// Record a window closing.
    pub fn closed(&mut self, id: i64) {
        if let Some(index) = self.ids.iter().position(|entry| *entry == id) {
            self.ids.remove(index);
        }
    }

    /// The ids, most recent last.
    pub fn list(&self) -> Vec<i64> {
        self.ids.clone()
    }
}
