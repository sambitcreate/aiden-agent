//! `renderer/lib/held-modifier-reveal.ts`: which modifier chord is held, so holding ⌘ (or a
//! customized equivalent) can reveal shortcut badges without flashing them during a quick chord.
//!
//! Rune reports every modifier's state with each press and release, so one snapshot replaces the
//! TypeScript's separate keydown and keyup bookkeeping.

use std::cell::Cell;
use std::collections::BTreeSet;

use aiden_keymap::accelerator::KeyboardPlatform;
use aiden_keymap::chat_shortcuts::chat_shortcut_reveal_modifier_sets;
use aiden_keymap::commands::CommandId;
use aiden_keymap::overrides::EffectiveBindings;
use aiden_ui::platform::Host;
use rune::Mods;

/// Delay before holding Command (Ctrl on Linux) reveals `⌘1-9` chat hints.
pub const SHORTCUT_REVEAL_DELAY_MS: f64 = 400.0;

/// Lifecycle phase for held-modifier shortcut hints.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RevealPhase {
    #[default]
    Idle,
    Pending {
        due_ms: f64,
    },
    Shown,
    /// Modifier-click multi-select (`⌘`-click) suppressed jump digits until modifier release.
    Picked,
}

/// Outcome of a modifier-flag snapshot update.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RevealUpdate {
    /// True only when visible hint state (`is_shown`) changed and requires a view rebuild.
    pub dirty: bool,
    /// Delay (ms) after which `tick(now_ms)` should be polled to reveal hints.
    pub wake_in_ms: Option<f64>,
}

/// Zero-dirty state machine for held-modifier shortcut hints (`Idle | Pending | Shown | Picked`).
///
/// Stores its phase in a [`Cell`] so arming or disarming a rapid `⌘` chord before the 400 ms
/// threshold never dirties view state until hints actually appear.
#[derive(Debug, Clone, Default)]
pub struct HeldModifierReveal {
    phase: Cell<RevealPhase>,
}

impl HeldModifierReveal {
    #[must_use]
    pub const fn new() -> Self {
        Self { phase: Cell::new(RevealPhase::Idle) }
    }

    #[must_use]
    pub fn phase(&self) -> RevealPhase {
        self.phase.get()
    }

    #[must_use]
    pub fn due_ms(&self) -> Option<f64> {
        match self.phase.get() {
            RevealPhase::Pending { due_ms } => Some(due_ms),
            RevealPhase::Idle | RevealPhase::Shown | RevealPhase::Picked => None,
        }
    }

    #[must_use]
    pub fn is_shown(&self) -> bool {
        matches!(self.phase.get(), RevealPhase::Shown)
    }

    /// Applies whether a complete reveal modifier chord is currently held at `now_ms`.
    pub fn on_modifiers(&self, complete_chord: bool, now_ms: f64) -> RevealUpdate {
        if complete_chord {
            match self.phase.get() {
                RevealPhase::Idle => {
                    self.phase.set(RevealPhase::Pending { due_ms: now_ms + SHORTCUT_REVEAL_DELAY_MS });
                    RevealUpdate { dirty: false, wake_in_ms: Some(SHORTCUT_REVEAL_DELAY_MS) }
                }
                RevealPhase::Pending { .. } | RevealPhase::Shown | RevealPhase::Picked => {
                    RevealUpdate { dirty: false, wake_in_ms: None }
                }
            }
        } else {
            let was_shown = matches!(self.phase.replace(RevealPhase::Idle), RevealPhase::Shown);
            RevealUpdate { dirty: was_shown, wake_in_ms: None }
        }
    }

    /// Advances the reveal timer to `now_ms`. Returns `true` when hints become visible.
    pub fn tick(&self, now_ms: f64) -> bool {
        if let RevealPhase::Pending { due_ms } = self.phase.get()
            && now_ms >= due_ms
        {
            self.phase.set(RevealPhase::Shown);
            return true;
        }
        false
    }

    /// Suppresses jump digits after a `⌘`-click multi-select until the modifier chord is released.
    /// Returns `true` when visible hints were hidden.
    pub fn mark_picked(&self) -> bool {
        matches!(self.phase.replace(RevealPhase::Picked), RevealPhase::Shown)
    }

    /// Cancels any pending or visible reveal (window blur or off-screen). Returns `true` if hidden.
    pub fn cancel(&self) -> bool {
        matches!(self.phase.replace(RevealPhase::Idle), RevealPhase::Shown)
    }
}

/// A modifier a shortcut chord can require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HeldModifier {
    /// ⌘, or the Super key.
    Meta,
    /// Control.
    Control,
    /// Option/Alt.
    Alt,
    /// Shift.
    Shift,
}

/// `namedModifierKey`: the modifier a DOM key name stands for, if any.
pub fn named_modifier_key(key: &str) -> Option<HeldModifier> {
    match key {
        "Meta" | "OS" | "Super" | "Hyper" => Some(HeldModifier::Meta),
        "Control" => Some(HeldModifier::Control),
        "Alt" => Some(HeldModifier::Alt),
        "Shift" => Some(HeldModifier::Shift),
        _ => None,
    }
}

/// `trackedModifiersFromSets`: every modifier some chord needs.
pub fn tracked_modifiers_from_sets(sets: &[Vec<HeldModifier>]) -> BTreeSet<HeldModifier> {
    sets.iter().flatten().copied().collect()
}

/// `completeHeldModifierSet`: whether every modifier of some chord is held.
pub fn complete_held_modifier_set(held: &BTreeSet<HeldModifier>, required: &[Vec<HeldModifier>]) -> bool {
    required.iter().any(|set| !set.is_empty() && set.iter().all(|modifier| held.contains(modifier)))
}

/// `heldModifiersAfterKeydown` and `heldModifiersAfterKeyup`: the tracked modifiers down in `mods`.
/// Nothing carries over from an earlier event, so a release the window never saw cannot stick.
pub fn held_modifiers(
    mods: Mods,
    platform: KeyboardPlatform,
    tracked: &BTreeSet<HeldModifier>,
) -> BTreeSet<HeldModifier> {
    // Off macOS Rune sets `cmd` for Ctrl, the primary modifier there.
    let darwin = platform == KeyboardPlatform::Darwin;
    [
        (HeldModifier::Meta, mods.logo || (darwin && mods.cmd)),
        (HeldModifier::Control, mods.ctrl || (!darwin && mods.cmd)),
        (HeldModifier::Alt, mods.alt),
        (HeldModifier::Shift, mods.shift),
    ]
    .into_iter()
    .filter_map(|(modifier, down)| (down && tracked.contains(&modifier)).then_some(modifier))
    .collect()
}

/// `chat.jump.1` to `chat.jump.9`.
pub const CHAT_JUMPS: [CommandId; 9] = [
    CommandId::ChatJump1,
    CommandId::ChatJump2,
    CommandId::ChatJump3,
    CommandId::ChatJump4,
    CommandId::ChatJump5,
    CommandId::ChatJump6,
    CommandId::ChatJump7,
    CommandId::ChatJump8,
    CommandId::ChatJump9,
];

/// The keyboard layout `host` uses.
pub fn keyboard_platform(host: Host) -> KeyboardPlatform {
    if host == Host::MacOs { KeyboardPlatform::Darwin } else { KeyboardPlatform::Other }
}

/// The modifier chords that reveal the chat number hints under `bindings`.
pub fn chat_jump_reveal_sets(bindings: &EffectiveBindings, platform: KeyboardPlatform) -> Vec<Vec<HeldModifier>> {
    let jumps = CHAT_JUMPS.map(|id| bindings.get(id));
    chat_shortcut_reveal_modifier_sets(&jumps, platform)
        .into_iter()
        .map(|set| set.into_iter().filter_map(named_modifier_key).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_modifier_chord_never_dirties_view_state() {
        let reveal = HeldModifierReveal::new();
        assert_eq!(reveal.phase(), RevealPhase::Idle);
        assert!(!reveal.is_shown());

        let arm = reveal.on_modifiers(true, 1000.0);
        assert!(!arm.dirty, "arming Pending must not dirty view state");
        assert_eq!(arm.wake_in_ms, Some(SHORTCUT_REVEAL_DELAY_MS));
        assert_eq!(reveal.phase(), RevealPhase::Pending { due_ms: 1400.0 });
        assert!(!reveal.is_shown());

        assert!(!reveal.tick(1399.0));
        assert!(!reveal.is_shown());

        let release = reveal.on_modifiers(false, 1200.0);
        assert!(!release.dirty, "releasing before 400ms must not dirty view state");
        assert_eq!(reveal.phase(), RevealPhase::Idle);
        assert!(!reveal.is_shown());
    }

    #[test]
    fn held_modifier_reveals_at_400ms_and_hides_on_release() {
        let reveal = HeldModifierReveal::new();
        let arm = reveal.on_modifiers(true, 500.0);
        assert!(!arm.dirty);
        assert_eq!(reveal.due_ms(), Some(900.0));

        assert!(!reveal.tick(899.5));
        assert!(reveal.tick(900.0));
        assert_eq!(reveal.phase(), RevealPhase::Shown);
        assert!(reveal.is_shown());
        assert_eq!(reveal.due_ms(), None);

        // Repeated modifier snapshots while held stay non-dirty.
        let repeat = reveal.on_modifiers(true, 950.0);
        assert!(!repeat.dirty);
        assert_eq!(repeat.wake_in_ms, None);

        // Release hides visible hints and marks dirty.
        let release = reveal.on_modifiers(false, 1000.0);
        assert!(release.dirty);
        assert_eq!(reveal.phase(), RevealPhase::Idle);
        assert!(!reveal.is_shown());
    }

    #[test]
    fn cmd_click_multi_select_picked_suppresses_jump_digits_until_release() {
        let reveal = HeldModifierReveal::new();
        reveal.on_modifiers(true, 100.0);
        // Cmd-click while Pending transitions to Picked without dirtying.
        assert!(!reveal.mark_picked());
        assert_eq!(reveal.phase(), RevealPhase::Picked);
        assert!(!reveal.is_shown());
        assert_eq!(reveal.due_ms(), None);

        // Reaching 400ms must NOT reveal hints while Picked.
        assert!(!reveal.tick(1000.0));
        assert!(!reveal.is_shown());
        // Continuing to hold Cmd stays Picked and does not re-arm.
        let still_held = reveal.on_modifiers(true, 1100.0);
        assert!(!still_held.dirty);
        assert_eq!(still_held.wake_in_ms, None);
        assert_eq!(reveal.phase(), RevealPhase::Picked);

        // Releasing Cmd resets Picked -> Idle without dirtying.
        let release = reveal.on_modifiers(false, 1200.0);
        assert!(!release.dirty);
        assert_eq!(reveal.phase(), RevealPhase::Idle);

        // Cmd-click after hints are already Shown hides them and marks dirty.
        reveal.on_modifiers(true, 2000.0);
        assert!(reveal.tick(2400.0));
        assert!(reveal.is_shown());
        assert!(reveal.mark_picked());
        assert_eq!(reveal.phase(), RevealPhase::Picked);
        assert!(!reveal.is_shown());
        assert!(!reveal.cancel());
        assert_eq!(reveal.phase(), RevealPhase::Idle);
    }
}
