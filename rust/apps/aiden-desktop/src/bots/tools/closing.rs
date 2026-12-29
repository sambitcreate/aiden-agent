//! How the Bots' services end when the app closes.

use super::{DesktopBotServices, locked};

impl DesktopBotServices {
    /// Stops the background timers and lets go of the runtime they ran on.
    pub fn detach(&self) {
        self.watchdog_slot.clear();
        // The connectors' apps hold the chats and the Bots.
        self.mcp_apps.clear();
        self.timers.clear();
        self.learning.detach();
        // A run the quit cut short still watches the live view, which keeps these services.
        let cut_short = std::mem::take(&mut *locked(&self.active_runs));
        drop(cut_short);
        if let Some(stop) = locked(&self.handoff_unsub).take() {
            stop.call();
        }
        let stop_access = std::mem::take(&mut *locked(&self.access_unsub));
        for stop in stop_access {
            stop.call();
        }
    }

    /// Stop background watchers cleanly on shutdown.
    pub fn shutdown(&self) {
        self.message_lifecycle.dispose();
        self.timers.clear();
        self.routine_preflight.dispose();
        self.run_watchdog.dispose();
        self.memory_review.shutdown();
        self.browser_tools.shutdown();
        if let Some(stop) = locked(&self.attention_stop).take() {
            stop.stop();
        }
    }
}
