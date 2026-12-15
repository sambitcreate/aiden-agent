//! The Live guard boundary (`renderer/components/live-guard.tsx`,
//! `renderer/shared/live-app-control.ts`).
//!
//! React marks guarded regions with `data-live-guard="you"` / `"confirm"` and checks
//! `el.closest('[data-live-guard="you"]')` before acting. Rune has no DOM attributes, so the
//! guard is attached to the real element tree with [`El::data`]: app control reads the nearest
//! guard with [`picked_guard`] on a [`rune::Picked`] hit, and the two marker types reproduce
//! the DOM rule that an outer (or inner) `you` always wins over `confirm`.

use rune::{El, Picked};

/// Who alone may use a guarded region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveGuard {
    /// Only the user may use anything inside.
    You,
    /// Controls ask the user first.
    Confirm,
    /// The region marks itself the user's even inside a confirm region.
    UserOwned,
}

impl LiveGuard {
    /// The guard as attached to Rune elements. `UserOwned` is an explicit `you`.
    pub const fn strong(self) -> Self {
        match self {
            Self::UserOwned => Self::You,
            other => other,
        }
    }
}

/// Marks an element (and, through hit-test inheritance, everything inside it) as the user's
/// alone. Purely present on the real rendered element; main's app-control port checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct YouGuardMarker;

/// Marks an element as asking the user before Live may act.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfirmGuardMarker;

/// Attaches `"you"` or `"confirm"` to a Rune element.
///
/// Separate marker types are used for the two guards so a hit finds both an outer `you` and an
/// inner `confirm`; [`picked_guard`] then applies the DOM rule `closest(you) || closest(confirm)`.
pub fn attach_guard(el: El, guard: LiveGuard) -> El {
    match guard.strong() {
        LiveGuard::You => el.data(YouGuardMarker),
        LiveGuard::Confirm => el.data(ConfirmGuardMarker),
        LiveGuard::UserOwned => el.data(YouGuardMarker),
    }
}

/// The effective guard of a hit element: a `you` region anywhere up the tree wins over a
/// `confirm` region.
pub fn picked_guard(picked: &Picked) -> Option<LiveGuard> {
    if picked.data::<YouGuardMarker>().is_some() {
        Some(LiveGuard::You)
    } else if picked.data::<ConfirmGuardMarker>().is_some() {
        Some(LiveGuard::Confirm)
    } else {
        None
    }
}

/// The effective guard of a region given its outer context and its own guard (`LiveGuard` in
/// React): an outer `you` never weakens. `UserOwned` is an explicit `you`.
#[must_use]
pub fn effective_guard(outer: Option<LiveGuard>, inner: Option<LiveGuard>) -> Option<LiveGuard> {
    match (outer.map(LiveGuard::strong), inner.map(LiveGuard::strong)) {
        (Some(LiveGuard::You), _) | (_, Some(LiveGuard::You)) => Some(LiveGuard::You),
        (Some(LiveGuard::Confirm), _) => Some(LiveGuard::Confirm),
        (None, Some(LiveGuard::Confirm)) => Some(LiveGuard::Confirm),
        _ => None,
    }
}

/// Marks a Rune region with its effective guard (React `LiveGuard` with `wrap`). The returned
/// element carries the marker for descendants and reports the guard through hit tests.
pub fn live_guard_region(el: El, inherited: Option<LiveGuard>, guard: LiveGuard) -> El {
    let effective = effective_guard(inherited, Some(guard)).unwrap_or(guard.strong());
    attach_guard(el, effective)
}

/// A portaled root inside a LiveGuard region: attaches the strongest of inherited/explicit,
/// or leaves the element untouched when neither applies (React `useLiveGuardAttributes`).
pub fn live_guard_portal(el: El, inherited: Option<LiveGuard>, explicit: Option<LiveGuard>) -> El {
    match effective_guard(inherited, explicit) {
        Some(guard) => attach_guard(el, guard),
        None => el,
    }
}

/// The marker attached to the ribbon's Confirm and Cancel (`data-live-confirm-answer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiveConfirmAnswerMarker;

/// Marks a control as answering the ribbon's confirmation (`data-live-confirm-answer`).
pub fn mark_confirm_answer(el: El) -> El {
    el.data(LiveConfirmAnswerMarker)
}

/// Whether a hit landed on the ribbon's Confirm or Cancel (`isLiveConfirmAnswerTarget`).
pub fn picked_answers_confirmation(picked: &Picked) -> bool {
    picked.data::<LiveConfirmAnswerMarker>().is_some()
}
