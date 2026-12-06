//! Covered-transcript hover surface suppression (`SuppressHoverSurfaces` / `DismissHoverSurfaces`
//! in `renderer/components/ui/hover-surface-context.tsx` and `renderer/components/scroll-area.tsx`).
//!
//! When a body replacement (subagent detail, Quick View) covers the transcript, hover cards and
//! tooltips inside the covered transcript stay closed, while:
//! - the replacement itself runs in an uncovered scope where its own tooltips open;
//! - portals/surfaces opened from a covered transcript (popover, dialog, alert dialog) establish
//!   their own uncovered scope so their tooltips still show;
//! - a side panel floating over the conversation bumps a one-shot dismissal epoch on the
//!   `false -> true` edge, closing currently open hover cards and tooltips once while allowing
//!   new focus/hover interactions on the visible strip to open them again.

/// Whether a hover surface (hover card or tooltip) is suppressed by a covering replacement or
/// belongs to its own surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverSurfaceScope {
    /// The ancestor transcript is covered by a body replacement.
    pub suppressed: bool,
    /// Monotonic dismissal epoch bumped each time a floating side panel slides over the pane.
    pub dismiss_epoch: u64,
}

impl HoverSurfaceScope {
    /// An uncovered surface (normal transcript, body replacement, or a popover/dialog/alert-dialog
    /// opened from a covered transcript).
    pub const fn uncovered() -> Self {
        Self { suppressed: false, dismiss_epoch: 0 }
    }

    /// A covered transcript whose hover cards and tooltips must stay closed.
    pub const fn covered(dismiss_epoch: u64) -> Self {
        Self { suppressed: true, dismiss_epoch }
    }

    /// A surface opened from inside a covered transcript (popover, dialog, alert dialog) resets
    /// suppression so its own tooltips can open.
    pub const fn own_surface(self) -> Self {
        Self { suppressed: false, dismiss_epoch: self.dismiss_epoch }
    }
}

/// Tracks the `when` boolean of `DismissHoverSurfaces` and bumps `epoch` only on the
/// `false -> true` edge so open cards close once when a side panel floats in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FloatingPanelDismissal {
    floating: bool,
    epoch: u64,
}

impl FloatingPanelDismissal {
    /// Updates the floating state and returns the current dismissal epoch.
    pub fn set_floating(&mut self, floating: bool) -> u64 {
        if floating && !self.floating {
            self.epoch += 1;
        }
        self.floating = floating;
        self.epoch
    }

    /// Current dismissal epoch.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }
}

/// State of one hover card or tooltip participating in [`HoverSurfaceScope`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverSurfaceState {
    open: bool,
    /// The dismissal epoch already applied to this surface.
    seen_epoch: u64,
}

impl HoverSurfaceState {
    /// Creates a surface starting open or closed at `epoch`.
    pub const fn new(open: bool, epoch: u64) -> Self {
        Self { open, seen_epoch: epoch }
    }

    /// Reconciles with `scope` (closes once when `scope.dismiss_epoch` advances; always hidden
    /// while `scope.suppressed` is true).
    pub fn sync(&mut self, scope: HoverSurfaceScope) {
        if scope.dismiss_epoch != self.seen_epoch {
            self.open = false;
            self.seen_epoch = scope.dismiss_epoch;
        }
    }

    /// Opens the surface (e.g. on focus or hover) if not suppressed.
    pub fn open(&mut self, scope: HoverSurfaceScope) {
        self.sync(scope);
        if !scope.suppressed {
            self.open = true;
        }
    }

    /// Closes the surface (e.g. on blur or pointer leave).
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the surface is currently visible under `scope`.
    pub const fn is_visible(&self, scope: HoverSurfaceScope) -> bool {
        !scope.suppressed && self.open && self.seen_epoch == scope.dismiss_epoch
    }
}

/// Every hover surface the transcript owns, keyed by stable element key, plus the floating
/// side panel's dismissal epoch. [`HoverSurfaceScope`] is derived from the covering state at
/// view time; opening and closing come from the trigger's hover/focus handlers.
#[derive(Clone, Debug, Default)]
pub struct HoverSurfaces {
    dismissal: FloatingPanelDismissal,
    states: std::collections::BTreeMap<String, HoverSurfaceState>,
}

impl HoverSurfaces {
    /// The dismissal epoch a side panel floating over the conversation last bumped.
    pub const fn epoch(&self) -> u64 {
        self.dismissal.epoch()
    }

    /// The scope for surfaces inside the transcript: covered while a body replacement shows.
    pub const fn scope(&self, suppressed: bool) -> HoverSurfaceScope {
        HoverSurfaceScope { suppressed, dismiss_epoch: self.dismissal.epoch() }
    }

    /// `DismissHoverSurfaces when={floating}`: a panel entering bumps the epoch once and closes
    /// every open card; the visible strip may open its own again while the panel stays.
    pub fn set_floating(&mut self, floating: bool) -> u64 {
        let before = self.dismissal.epoch();
        let epoch = self.dismissal.set_floating(floating);
        if epoch != before {
            let scope = HoverSurfaceScope { suppressed: false, dismiss_epoch: epoch };
            for state in self.states.values_mut() {
                state.sync(scope);
            }
        }
        epoch
    }

    /// The trigger was hovered or focused (`open`) or left (`!open`).
    pub fn set(&mut self, key: &str, open: bool, scope: HoverSurfaceScope) {
        // The epoch always comes from this state, so a handler holding an older view request
        // cannot reopen a surface the panel already dismissed.
        let current = HoverSurfaceScope { suppressed: scope.suppressed, dismiss_epoch: self.dismissal.epoch() };
        let state =
            self.states.entry(key.to_owned()).or_insert_with(|| HoverSurfaceState::new(false, current.dismiss_epoch));
        if open {
            state.open(current);
        } else {
            state.close();
        }
    }

    /// The surface shows under `scope`.
    pub fn visible(&self, key: &str, scope: HoverSurfaceScope) -> bool {
        self.states.get(key).is_some_and(|state| state.is_visible(scope))
    }

    /// Forgets surfaces whose elements left the tree.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.states.retain(|key, _| keep(key));
    }
}
