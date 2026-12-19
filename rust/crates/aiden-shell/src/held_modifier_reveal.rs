//! `renderer/lib/held-modifier-reveal.ts`: which modifier chord is held, so holding ⌘ (or a
//! customized equivalent) can reveal shortcut badges without flashing them during a quick chord.
//!
//! Rune reports every modifier's state with each press and release, so one snapshot replaces the
//! TypeScript's separate keydown and keyup bookkeeping.

use std::collections::BTreeSet;

use aiden_keymap::accelerator::KeyboardPlatform;
use aiden_keymap::chat_shortcuts::chat_shortcut_reveal_modifier_sets;
use aiden_keymap::commands::CommandId;
use aiden_keymap::overrides::EffectiveBindings;
use aiden_ui::platform::Host;
use rune::Mods;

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
