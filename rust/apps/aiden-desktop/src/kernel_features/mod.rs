//! The features the window's [`Kernel`] is assembled from. Each owns its state in
//! `kernel.slots`, its overlays in `kernel.overlays` and its poll work in `kernel.lifecycle`,
//! so new window state never adds a field to [`App`]. A feature that belongs to one module
//! declares itself there (`crate::workspace_remove::WorkspaceRemove`); this module holds the
//! list, the layers and the window-wide ones.

mod stages;

use std::cell::Cell;

use aiden_kernel::{
    Feature, Kernel, KernelBuilder, KernelError, KernelHost, LayerId, OverlayRegistration, Slot, StateSlots,
};
use aiden_keymap::CommandSurface;

use crate::app::App;

pub use stages::{Stages, TITLE_REVEAL_UNTIL};

/// Modal confirmations and dialogs.
pub const DIALOG_LAYER: LayerId = LayerId("dialog");
/// In-window menus drawn above every dialog.
pub const MENU_LAYER: LayerId = LayerId("menu");

/// The in-window fallback popup menu's overlay id (platforms without native popups).
pub const POPUP_MENU_OVERLAY: &str = "app-popup-menu";
/// Its pending request (`App::on_popup_menu`).
pub static POPUP_MENU: Slot<Option<rune::PopupMenuRequest>> = Slot::new();

/// What the last frame saw of the system and the window. The view records it from `&App`
/// (cells, never a tracked read) and `poll` applies a change.
#[derive(Debug, Default)]
pub struct FrameSeen {
    /// The system appearance (`nativeTheme.shouldUseDarkColors`).
    pub dark: Cell<Option<bool>>,
    /// The system's `prefers-reduced-motion`, so a "System" Reduce Motion preference follows the
    /// OS as the TS appearance engine does.
    pub reduced_motion: Cell<Option<bool>>,
    /// The root's size the frame laid out at.
    pub viewport: Cell<Option<(f32, f32)>>,
}

/// See [`FrameSeen`].
pub static FRAME_SEEN: Slot<FrameSeen> = Slot::new_untracked_mut();

/// Poll bookkeeping for the open transcript. Only `poll` and `sync` read it, on every pass, so
/// writing it never rebuilds a region.
#[derive(Debug, Default)]
pub struct TranscriptPoll {
    /// The deadline `poll` last asked a frame for (a reveal release, a fold landing, Copied
    /// expiring, the jump button showing): reaching it redraws even when no state changed.
    pub due: Option<f64>,
    /// Last O(1) digest of the non-`messages` live/overlay transcript fields, used to bump
    /// `App::transcript_find_rev` only when those fields change.
    pub live_digest: u64,
}

/// See [`TranscriptPoll`].
pub static TRANSCRIPT_POLL: Slot<TranscriptPoll> = Slot::new_untracked_mut();

/// The window-wide slots and overlays.
struct Window;

impl Feature<App> for Window {
    fn id(&self) -> &'static str {
        "window"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.add_overlay_layers(&[DIALOG_LAYER, MENU_LAYER])?;
        builder.register_slot(&FRAME_SEEN)?.register_slot(&TRANSCRIPT_POLL)?.register_slot(&POPUP_MENU)?;
        // The Rune menu element hears its own keys, Escape included.
        builder.register_overlay(OverlayRegistration::new(POPUP_MENU_OVERLAY, MENU_LAYER).ignore_escape())?;
        Ok(())
    }
}

/// Every feature, in registration order. [`Window`] comes first: it declares the layers.
pub const FEATURES: &[&dyn Feature<App>] = &[
    &Window,
    &crate::workspace_remove::WorkspaceRemove,
    &crate::updates_ui::UpdatesUi,
    &crate::hosts::models::AgentSliderToast,
    &crate::hosts::voice::VoiceDownloads,
    &Stages,
];

/// A builder over the desktop command surface with every feature registered.
///
/// # Errors
/// The first registration conflict.
pub fn builder() -> Result<KernelBuilder<App>, KernelError> {
    let mut builder = Kernel::builder(CommandSurface::full());
    for feature in FEATURES {
        builder.with_feature(*feature)?;
    }
    Ok(builder)
}

impl KernelHost for App {
    fn kernel(&self) -> &Kernel<Self> {
        &self.kernel
    }
    fn kernel_mut(&mut self) -> &mut Kernel<Self> {
        &mut self.kernel
    }
}

/// The window's feature state.
pub(crate) fn slots(s: &App) -> &StateSlots {
    &s.kernel.slots
}

/// What the last frame recorded, if any.
pub(crate) fn seen<T>(s: &App, read: fn(&FrameSeen) -> Option<T>) -> Option<T> {
    slots(s).peek(&FRAME_SEEN).and_then(read)
}

/// The frame saw the system's appearance and reduced motion; a change wakes `poll` to apply it.
pub(crate) fn observe_system(s: &App, dark: bool, reduced: bool) {
    let Some(seen) = slots(s).peek(&FRAME_SEEN) else { return };
    let dark_changed = seen.dark.replace(Some(dark)) != Some(dark) && dark != s.env.dark;
    let motion_changed =
        seen.reduced_motion.replace(Some(reduced)) != Some(reduced) && reduced != s.system_reduced_motion;
    if dark_changed || motion_changed {
        s.services.wake.wake();
    }
}

/// Opens overlay `id` with its state in `slot`. Both change together, so an overlay the kernel
/// says is open always has something to show.
pub(crate) fn open<T: 'static>(s: &mut App, id: &'static str, slot: &'static Slot<Option<T>>, value: T) {
    if let Err(error) = s.kernel.open_with(id, slot, value, None) {
        // Only a feature missing from `FEATURES` gets here; the startup test covers the list.
        debug_assert!(false, "overlay `{id}` did not open: {error}");
        eprintln!("aiden: overlay `{id}` did not open: {error}");
    }
}

/// Closes overlay `id` and takes its state.
pub(crate) fn close<T: 'static>(s: &mut App, id: &'static str, slot: &'static Slot<Option<T>>) -> Option<T> {
    s.kernel.close_with(id, slot)
}

#[cfg(test)]
mod tests {
    use aiden_kernel::Phase;

    use super::*;

    /// Everything registered resolves: no conflict, unknown layer or stage, and no cycle.
    #[test]
    fn every_registered_feature_resolves_into_the_startup_kernel() {
        let kernel = builder().and_then(KernelBuilder::build).unwrap();
        let ids: Vec<&str> = FEATURES.iter().map(|feature| feature.id()).collect();
        assert_eq!(kernel.features(), ids, "each feature registers once, under its own id");

        // The slots each feature declares are there with their first value.
        assert!(kernel.slots.peek(&POPUP_MENU).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&FRAME_SEEN).is_some_and(|seen| seen.dark.get().is_none()));
        assert!(kernel.slots.peek(&TRANSCRIPT_POLL).is_some_and(|poll| poll.due.is_none() && poll.live_digest == 0));
        assert!(kernel.slots.peek(&TITLE_REVEAL_UNTIL).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::workspace_remove::REMOVE_TARGET).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::hosts::models::SLIDER_ACTION_TOAST).is_some_and(Option::is_none));
        assert!(kernel.slots.peek(&crate::hosts::voice::VOICE_DOWNLOADS).is_some_and(Vec::is_empty));

        // The order the view paints them in, bottom to top.
        assert_eq!(kernel.overlays.stacking_order(), ["remove-workspace", "whats-new", "app-popup-menu"]);

        let order = kernel.lifecycle.order();
        assert_eq!(
            order,
            [
                "foundation-models.recheck",
                "sidebar.title-reveal",
                "composer.question-countdown",
                "sidebar.update-banner",
                "updates.toast-pulse",
                "shell.hover-preview",
                "environment.quick-view",
                "palette.result-count",
            ]
        );
        let phases: Vec<Phase> = order.iter().filter_map(|id| kernel.lifecycle.phase_of(id)).collect();
        assert!(phases.is_sorted(), "phases run in order: {phases:?}");
    }

    /// The kernel the app launches with is this one, with the command table on top.
    #[test]
    fn the_launch_kernel_carries_the_features_and_the_commands() {
        let kernel = crate::commands::kernel();
        assert_eq!(kernel.features().len(), FEATURES.len(), "the features registered (no fallback kernel)");
        assert!(kernel.commands.is_available(aiden_keymap::CommandId::SettingsOpen));
    }
}
