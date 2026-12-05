//! Ports renderer/lib/focus-return.ts
//!
//! Put focus back after something closes. Each candidate gets a turn and counts only if focus
//! really landed on it; when none takes it and focus is lost (nothing focused, or still inside
//! the surface that closed), the region's entry (the message box by default) and then the app's
//! focus root do. Focus the app already moved somewhere on purpose stays there.
//!
//! The tree is reached through [`FocusWorld`]: Rune views implement it over presented elements
//! and `Tx::focus`; tests implement it over a fake document.

/// What `returnFocus` needs from the element tree.
pub trait FocusWorld {
    /// An element handle (a Rune key).
    type Id: Clone + PartialEq;

    /// Shown, not inert, hidden, `aria-hidden` or disabled.
    fn usable(&self, id: &Self::Id) -> bool;
    /// Focuses `id` (`preventScroll` as given) while `restoring` is set; whether focus landed.
    fn focus(&mut self, id: &Self::Id, restoring: bool) -> bool;
    /// The focused element, if any (`document.activeElement`, not body).
    fn active(&self) -> Option<Self::Id>;
    /// Whether `ancestor` contains `id` (the closing surface).
    fn contains(&self, ancestor: &Self::Id, id: &Self::Id) -> bool;
    /// `focusRegionEntry(region)`.
    fn region_entry(&self, region: &str) -> Option<Self::Id>;
    /// `[data-app-focus-root]`.
    fn app_root(&self) -> Option<Self::Id>;
}

/// `ReturnFocusOptions`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReturnFocusOptions<Id> {
    /// The area whose entry is the fallback; `None` for none. Default: the message box.
    pub region: Option<&'static str>,
    /// The surface that is closing: focus still inside it counts as lost.
    pub closing: Option<Id>,
}

impl<Id> Default for ReturnFocusOptions<Id> {
    fn default() -> Self {
        Self { region: Some("composer"), closing: None }
    }
}

/// `returnFocus(candidates, options)`: the element that holds focus, or `None` when nothing
/// would take it (focus is left where it was).
pub fn return_focus<W: FocusWorld>(
    world: &mut W,
    candidates: &[Option<W::Id>],
    options: &ReturnFocusOptions<W::Id>,
) -> Option<W::Id> {
    fn take<W: FocusWorld>(world: &mut W, id: Option<W::Id>) -> Option<W::Id> {
        let id = id?;
        if !world.usable(&id) {
            return None;
        }
        world.focus(&id, true).then_some(id)
    }
    for candidate in candidates {
        if let Some(landed) = take(world, candidate.clone()) {
            return Some(landed);
        }
    }
    let lost = match world.active() {
        None => true,
        Some(active) => options.closing.as_ref().is_some_and(|c| world.contains(c, &active)),
    };
    if !lost {
        return None;
    }
    let entry = options.region.and_then(|r| world.region_entry(r));
    if let Some(landed) = take(world, entry) {
        return Some(landed);
    }
    let root = world.app_root();
    take(world, root)
}

/// After a menu closes: whether focus goes back to its trigger. It does unless the chosen item
/// moved focus somewhere on purpose (a surface that opened after it): focus that is lost, still
/// inside the menu, or sitting on the app's focus root counts as not moved.
pub fn menu_should_return<W: FocusWorld>(world: &W, menu: Option<&W::Id>) -> bool {
    match world.active() {
        None => true,
        Some(active) => {
            !world.usable(&active)
                || menu.is_some_and(|m| world.contains(m, &active))
                || world.app_root().is_some_and(|root| root == active)
        }
    }
}
