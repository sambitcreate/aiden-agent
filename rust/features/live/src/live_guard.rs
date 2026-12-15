//! The Live guard boundary (`renderer/components/live-guard.tsx`,
//! `renderer/shared/live-app-control.ts`).

/// The guard attribute placed on the guard region.
pub const LIVE_GUARD_ATTRIBUTE: &str = "data-live-guard";
/// Marks the ribbon's Confirm and Cancel while Live waits for an OK.
pub const LIVE_CONFIRM_ANSWER_ATTRIBUTE: &str = "data-live-confirm-answer";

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
    /// Attribute value for this guard.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::You => "you",
            Self::Confirm => "confirm",
            Self::UserOwned => "you",
        }
    }
}

/// Attributes a guarded region carries; an inner confirm never weakens an outer you.
#[must_use]
pub fn guard_attributes(outer: Option<LiveGuard>, inner: Option<LiveGuard>) -> Vec<(&'static str, &'static str)> {
    let effective = match (outer, inner) {
        (Some(LiveGuard::You), _) => Some(LiveGuard::You),
        (Some(LiveGuard::Confirm), Some(LiveGuard::UserOwned)) => Some(LiveGuard::You),
        (Some(guard), _) => Some(guard),
        (None, Some(guard)) => Some(guard),
        (None, None) => None,
    };
    match effective {
        Some(guard) => vec![(LIVE_GUARD_ATTRIBUTE, guard.as_str())],
        None => Vec::new(),
    }
}

/// Whether an input event target answers the ribbon's confirmation.
#[must_use]
pub fn is_confirm_answer_target(has_confirm_answer_attribute: bool) -> bool {
    has_confirm_answer_attribute
}
