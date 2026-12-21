//! The window's main areas, in the order F6 visits them (TS `renderer/lib/focus-regions.ts`):
//! the sidebar, the conversation, the message box and the side panel; ⇧F6 goes the other way.
//! An area that is closed, hidden or absent on this page is skipped. Focus lands on the area's
//! entry point: the conversation itself, the selected tab, the sidebar's current row, the
//! message box. ⌥↑ and ⌥↓ step through the replies, from the conversation or an empty message
//! box, landing on the reply's actions (Copy).
//!
//! The DOM version finds areas by `data-focus-region`; here the app lists them as
//! [`RegionSpec`]s with their element keys, and Rune's `Tx::focus_within` says which holds focus.

use aiden_shell_core::focus::{FOCUS_REGIONS, FocusRegion, cycle_focus_region};
use rune::{Key, KeyEvent, Tx};

/// How a screen-reader user leaves an area. Spoken as the description of each area's landmark, so
/// the way out of a pane is heard on the way in.
pub const AREA_HINT: &str = "Press F6 for the next area, or Shift F6 for the previous one.";

/// One area on this page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionSpec {
    pub region: FocusRegion,
    /// The area's element key (`data-focus-region`).
    pub container: String,
    /// Where focus lands, or `None` when the area holds nothing to focus.
    pub entry: Option<String>,
}

impl RegionSpec {
    pub fn new(region: FocusRegion, container: impl Into<String>, entry: impl Into<String>) -> Self {
        Self { region, container: container.into(), entry: Some(entry.into()) }
    }
}

/// TS `focusRegionOf`: the area holding focus.
pub fn current_region(specs: &[RegionSpec], tx: &Tx) -> Option<FocusRegion> {
    specs.iter().find(|s| tx.focus_within(&s.container)).map(|s| s.region)
}

/// TS `focusRegionEntry`.
pub fn region_entry(specs: &[RegionSpec], region: FocusRegion) -> Option<&str> {
    specs.iter().find(|s| s.region == region).and_then(|s| s.entry.as_deref())
}

/// TS `focusRegion`: move focus into `region`. False when the page has no such area.
pub fn focus_region(specs: &[RegionSpec], region: FocusRegion, tx: &mut Tx) -> bool {
    match region_entry(specs, region) {
        Some(entry) => {
            tx.focus(entry.to_owned(), true);
            true
        }
        None => false,
    }
}

/// TS `cycleFocusRegion`: focus the next (or previous) area after the one holding focus.
pub fn cycle(specs: &[RegionSpec], backwards: bool, tx: &mut Tx) -> Option<FocusRegion> {
    let current = current_region(specs, tx);
    let next = cycle_focus_region(current, |r| region_entry(specs, r).is_some(), backwards, false)?;
    focus_region(specs, next, tx).then_some(next)
}

/// What keeps area navigation off (TS `typingRedirectBlockedByOverlay` and the dispatcher's
/// guards).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AreaGuards {
    /// An application modal (onboarding, a lock) covers the window.
    pub application_modal: bool,
    /// A dialog, menu or picker is open.
    pub overlay_open: bool,
    /// The shortcut recorder holds focus.
    pub recording: bool,
    /// An input method is composing.
    pub composing: bool,
}

impl AreaGuards {
    fn blocked(&self) -> bool {
        self.application_modal || self.overlay_open || self.recording || self.composing
    }
}

/// TS `handleAreaFocusKey`: F6 and ⇧F6 (no ⌘, Control or Alt) cycle the areas. Call it from the
/// root's key preview, as the web runs it in the capture phase: Rune's own F6 (landmark cycling)
/// runs after an element's handlers, and a focused text field keeps the key from bubbling.
///
/// True when the key is area navigation's: also under a guard, where it does nothing, so Rune's
/// landmark cycling never moves focus behind a menu, dialog, recorder or input method. With a
/// modifier, it is left alone.
pub fn area_focus_key(specs: &[RegionSpec], ev: &KeyEvent, guards: AreaGuards, tx: &mut Tx) -> bool {
    if ev.key != Key::Function(6) || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
        return false;
    }
    if !guards.blocked() {
        cycle(specs, ev.mods.shift, tx);
    }
    true
}

/// A reply in the conversation (`data-transcript-reply`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTarget {
    /// The reply's element key.
    pub container: String,
    /// Its first action (Copy), or `None` to focus the reply itself.
    pub action: Option<String>,
}

/// The conversation and message box for ⌥↑ / ⌥↓.
#[derive(Clone, Copy, Debug)]
pub struct ReplyNav<'a> {
    pub replies: &'a [ReplyTarget],
    /// The message box's element key and whether it is empty.
    pub composer: Option<(&'a str, bool)>,
}

/// TS `stepReply`: the reply after (`1`) or before (`-1`) the one holding focus; from outside a
/// reply, ⌥↑ starts at the latest.
pub fn step_reply(nav: ReplyNav<'_>, direction: i32, from_conversation: bool, tx: &mut Tx) -> bool {
    let replies = nav.replies;
    if replies.is_empty() {
        return false;
    }
    let index = if from_conversation { replies.iter().position(|r| tx.focus_within(&r.container)) } else { None };
    let next = match index {
        Some(i) => {
            let j = i as i32 + direction;
            (j >= 0).then(|| replies.get(j as usize)).flatten()
        }
        None if direction == -1 => replies.last(),
        None => None,
    };
    let Some(next) = next else { return false };
    tx.focus(next.action.clone().unwrap_or_else(|| next.container.clone()), true);
    true
}

/// TS `useReplyFocusKeys`: ⌥↑ / ⌥↓ from the conversation, or from the message box while it is
/// empty (in a box with text ⌥↑ moves the caret). ⌥↓ past the latest reply returns to the box.
pub fn reply_key(specs: &[RegionSpec], nav: ReplyNav<'_>, ev: &KeyEvent, guards: AreaGuards, tx: &mut Tx) -> bool {
    if !matches!(ev.key, Key::Up | Key::Down)
        || !ev.mods.alt
        || ev.mods.cmd
        || ev.mods.ctrl
        || ev.mods.logo
        || ev.mods.shift
        || guards.blocked()
    {
        return false;
    }
    let from_conversation = current_region(specs, tx) == Some(FocusRegion::Chat);
    let empty_box = nav.composer.is_some_and(|(key, empty)| empty && tx.focused() == Some(key));
    if !from_conversation && !empty_box {
        return false;
    }
    let direction = if ev.key == Key::Up { -1 } else { 1 };
    step_reply(nav, direction, from_conversation, tx)
        || (from_conversation && direction == 1 && focus_region(specs, FocusRegion::Composer, tx))
}

/// TS `focusRegionWhenShown`: focus `region` as soon as it is on screen, for a moment after
/// something that covered the window goes away. A new page's area takes focus too; it stops once
/// anything else takes focus, or after the timeout. The app polls it on each commit.
#[derive(Clone, Debug, PartialEq)]
pub struct FocusWhenShown {
    region: FocusRegion,
    deadline_ms: f64,
    focused: Option<String>,
    done: bool,
}

/// TS `focusRegionWhenShown`'s default timeout.
pub const WHEN_SHOWN_TIMEOUT_MS: f64 = 2000.0;

impl FocusWhenShown {
    pub fn new(region: FocusRegion, now_ms: f64) -> Self {
        Self { region, deadline_ms: now_ms + WHEN_SHOWN_TIMEOUT_MS, focused: None, done: false }
    }

    /// Whether it still watches.
    pub fn active(&self) -> bool {
        !self.done
    }

    /// One attempt: focuses the area's entry while nothing holds focus (or focus is still where
    /// this put it and the page swapped the area); stops when focus moved elsewhere.
    pub fn poll(&mut self, specs: &[RegionSpec], now_ms: f64, tx: &mut Tx) {
        if self.done || now_ms >= self.deadline_ms {
            self.done = true;
            return;
        }
        let active = tx.focused().map(str::to_owned);
        let entry = region_entry(specs, self.region).map(str::to_owned);
        match (&active, &self.focused) {
            (None, _) => {
                if let Some(entry) = entry {
                    tx.focus(entry.clone(), false);
                    self.focused = Some(entry);
                }
            }
            (Some(a), Some(f)) if a == f || entry.as_ref().is_some_and(|e| e != f) => {
                // Still ours: follow the area when the page swapped it. Removing the element this
                // focused moves Rune's focus to a neighbour (the web's goes to the body), so a
                // swapped area counts as ours too.
                if let Some(entry) = entry.filter(|e| e != a) {
                    tx.focus(entry.clone(), false);
                    self.focused = Some(entry);
                }
            }
            _ => self.done = true,
        }
    }
}

/// Every area in visiting order (re-exported for hosts).
pub const REGIONS: [FocusRegion; 4] = FOCUS_REGIONS;
