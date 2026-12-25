//! Global dictation driven by the desktop's own hold shortcut on Linux: the press, release and loss
//! callbacks of `linuxDictationPortal` (`main/services/shortcut.ts`).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_voice::portal::PortalEvent;

use super::{DictationRuntime, apply_effects, toggle_at};
use crate::app::App;
use crate::dictation_linux::LinuxPortalHost;

/// `resolveDictationPortalHelper`: the packaged GlobalShortcuts helper beside the app.
pub(super) fn packaged_helper() -> Option<PathBuf> {
    let helper = std::env::current_exe().ok()?.parent()?.join("aiden-global-shortcuts-portal");
    helper.is_file().then_some(helper)
}

impl DictationRuntime {
    /// The desktop's hold shortcut on Linux (`linuxDictationPortal`).
    pub fn linux_portal(&self) -> &Arc<LinuxPortalHost> {
        &self.coordinator.deps().portal
    }

    /// Installs the portal supervisor (tests start a script as its helper).
    pub fn set_linux_portal(&mut self, portal: Arc<LinuxPortalHost>) {
        let deps = self.coordinator.deps_mut();
        let ui = self.ui.clone();
        portal.listen(Arc::clone(&deps.clock), move || ui.wake());
        deps.portal = portal;
    }
}

/// `notifyLinuxDictationLoss`: the desktop's hold shortcut is gone, so no release can end a
/// dictation in progress. It is cancelled, never left recording.
pub(crate) fn session_ended(s: &mut App) {
    s.dictation.coordinator.deps_mut().portal_pressed = false;
    s.dictation.coordinator.cancel();
    apply_effects(s);
}

/// The desktop pressed, released or dropped its hold shortcut at `at`.
pub(super) fn apply(s: &mut App, event: PortalEvent, at: u64) {
    match event {
        PortalEvent::Activated => {
            s.dictation.coordinator.deps_mut().portal_pressed = true;
            toggle_at(s, at);
        }
        PortalEvent::Deactivated => {
            let deps = s.dictation.coordinator.deps_mut();
            deps.portal_pressed = false;
            if let Some(operation_id) = deps.release_watch.clone() {
                s.dictation.coordinator.release_at(Some(&operation_id), at);
            }
        }
        PortalEvent::Lost => {
            session_ended(s);
            // The ordinary toggle takes the chord back.
            crate::menu::apply_shortcuts(s);
        }
    }
}
