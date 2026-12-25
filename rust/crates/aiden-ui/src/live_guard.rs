//! The Live app-control guard on cards that ask the person for a decision
//! (`renderer/components/live-guard.tsx`, `renderer/shared/live-app-control.ts`).
//!
//! React marks guarded regions with `data-live-guard="you"`. Rune has no DOM attributes, so the
//! guard is attached to the real element tree with [`rune::El::data`]: app control reads the
//! nearest guard with [`picked_live_guard`] on a [`rune::Picked`] hit.

use rune::{El, Picked};

/// The nearest `data-live-guard` value on a hit-tested element or its ancestors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveGuard(pub &'static str);

/// The guard value on a hit element, if any.
pub fn picked_live_guard(picked: &Picked) -> Option<&'static str> {
    picked.data::<LiveGuard>().map(|g| g.0)
}

/// Marks `el` as the user's alone (`data-live-guard="you"`): Aiden Live never presses anything
/// inside a card that asks the person for a decision.
pub fn live_guard_you(el: El) -> El {
    el.data(LiveGuard("you"))
}
