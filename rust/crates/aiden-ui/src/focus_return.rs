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

/// The message box's entry point (`focusRegionEntry("composer")`; the composer input).
pub const MESSAGE_BOX_ENTRY_KEY: &str = "composer-input";
/// The app's focus root (`[data-app-focus-root]`).
pub const APP_FOCUS_ROOT_KEY: &str = "app-focus-root";

/// Where focus may go when an overlay closes, beyond its opener. Rune's runtime already keeps
/// focus the app moved on purpose and drops focus with the closing surface; these are the keys
/// `returnFocus` falls back to (`renderer/lib/focus-return.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingFocus {
    /// The trigger that opened the surface still exists. A deleted row's dialog sets this false
    /// so focus lands in the message box rather than on the page.
    pub opener_present: bool,
    /// The message box's entry point, when the app has one.
    pub composer_entry: Option<String>,
    /// The app's focus root.
    pub app_root: Option<String>,
}

impl Default for ClosingFocus {
    fn default() -> Self {
        Self {
            opener_present: true,
            composer_entry: Some(MESSAGE_BOX_ENTRY_KEY.to_owned()),
            app_root: Some(APP_FOCUS_ROOT_KEY.to_owned()),
        }
    }
}

/// [`FocusWorld`] over Rune's `Tx`: the candidate list is the app's keys, and `Tx::return_focus`
/// performs the move with Rune's own rules (a focus request the same change made wins, a modal
/// that opened keeps focus, a closing surface hands it back). Rune's element tree is not visible
/// from a handler, so presence is what the caller reports, and a key that does not show simply
/// leaves focus where it was.
pub struct TxFocus<'a> {
    pub tx: &'a mut rune::Tx,
    /// Whether the returned focus draws the keyboard ring (the person was using the keyboard).
    pub ring: bool,
    pub closing: ClosingFocus,
    pub opener: Option<String>,
}

impl TxFocus<'_> {
    fn candidates(&self) -> [Option<&str>; 3] {
        [
            self.opener.as_deref().filter(|_| self.closing.opener_present),
            self.closing.composer_entry.as_deref(),
            self.closing.app_root.as_deref(),
        ]
    }
}

impl FocusWorld for TxFocus<'_> {
    type Id = String;

    fn usable(&self, id: &String) -> bool {
        self.candidates().iter().flatten().any(|candidate| candidate == id)
    }

    fn focus(&mut self, id: &String, _restoring: bool) -> bool {
        self.tx.return_focus(id.clone(), self.ring);
        true
    }

    fn active(&self) -> Option<String> {
        // `Tx` cannot report focus; `Tx::return_focus` itself keeps focus the app moved on
        // purpose, and a missing key leaves it where it was.
        None
    }

    fn contains(&self, _ancestor: &String, _id: &String) -> bool {
        false
    }

    fn region_entry(&self, region: &str) -> Option<String> {
        (region == "composer").then(|| self.closing.composer_entry.clone()).flatten()
    }

    fn app_root(&self) -> Option<String> {
        self.closing.app_root.clone()
    }
}

/// Hand focus back after a dialog, menu or popover closes: its opener when it is still there,
/// else the message box's entry, else the app's focus root (TS `returnFocus`). The ring draws
/// only when `ring` says the keyboard was in use. Returns the key focus was asked to take.
pub fn return_closing_focus(
    opener: Option<&str>,
    closing: &ClosingFocus,
    ring: bool,
    tx: &mut rune::Tx,
) -> Option<String> {
    let mut world = TxFocus { tx, ring, closing: closing.clone(), opener: opener.map(str::to_owned) };
    let opener = world.opener.clone().filter(|_| closing.opener_present);
    let options = ReturnFocusOptions { region: Some("composer"), closing: None };
    return_focus(&mut world, &[opener], &options)
}
