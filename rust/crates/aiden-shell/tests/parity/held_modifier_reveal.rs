//! port-of: renderer/lib/held-modifier-reveal.test.ts

use std::collections::BTreeSet;

use aiden_keymap::accelerator::KeyboardPlatform;
use aiden_keymap::commands::CommandId;
use aiden_keymap::overrides::{Undefined, effective_bindings};
use aiden_rune_test::Harness;
use aiden_shell::fake::FakeShell;
use aiden_shell::held_modifier_reveal::HeldModifier::{Meta, Shift};
use aiden_shell::held_modifier_reveal::{
    CHAT_JUMPS, chat_jump_reveal_sets, complete_held_modifier_set, held_modifiers, named_modifier_key,
    tracked_modifiers_from_sets,
};
use aiden_shell::sidebar::modifiers_changed;
use rune::Mods;

use crate::support::{mount, one_workspace};

const DARWIN: KeyboardPlatform = KeyboardPlatform::Darwin;

fn command() -> Mods {
    Mods { cmd: true, logo: true, ..Mods::default() }
}

/// ts: maps left-OS Command keys onto Meta
#[test]
fn maps_left_os_command_keys_onto_meta() {
    assert_eq!(named_modifier_key("Meta"), Some(Meta));
    assert_eq!(named_modifier_key("OS"), Some(Meta));
    assert_eq!(named_modifier_key("Super"), Some(Meta));
    assert_eq!(named_modifier_key("a"), None);
}

/// ts: holding Command completes the default chat-jump chord
#[test]
fn holding_command_completes_the_default_chat_jump_chord() {
    let required = chat_jump_reveal_sets(&effective_bindings(Undefined, None), DARWIN);
    assert_eq!(required, [vec![Meta]]);
    let held = held_modifiers(command(), DARWIN, &tracked_modifiers_from_sets(&required));
    assert!(complete_held_modifier_set(&held, &required));
}

/// ts: a chord that starts after the window is focused still seeds Meta from metaKey
#[test]
fn a_chord_that_starts_after_the_window_is_focused_still_seeds_meta_from_meta_key() {
    // Only the flags say ⌘ is down; its own press was never seen.
    let tracked = tracked_modifiers_from_sets(&[vec![Meta]]);
    assert_eq!(held_modifiers(Mods { cmd: true, ..Mods::default() }, DARWIN, &tracked), BTreeSet::from([Meta]));
}

/// ts: releasing Command or leaving a customized chord hides the hint
#[test]
fn releasing_command_or_leaving_a_customized_chord_hides_the_hint() {
    let mut bindings = effective_bindings(Undefined, None);
    for id in CHAT_JUMPS {
        bindings.set(id, None);
    }
    bindings.set(CommandId::ChatJump1, Some("Command+Shift+1"));
    let required = chat_jump_reveal_sets(&bindings, DARWIN);
    let tracked = tracked_modifiers_from_sets(&required);
    let complete = |mods: Mods| complete_held_modifier_set(&held_modifiers(mods, DARWIN, &tracked), &required);
    assert!(complete(Mods { shift: true, ..command() }));
    assert!(!complete(command()));
    assert!(held_modifiers(Mods::default(), DARWIN, &tracked).is_empty());
    assert_eq!(tracked, BTreeSet::from([Meta, Shift]));

    // The sidebar follows the customized chord: ⌘ alone arms nothing, ⇧⌘ does, leaving it disarms.
    let mut h = mount(one_workspace(&["First"]));
    h.update(move |s, _| s.ui.follow_chat_jump_bindings(&bindings));
    let step = |h: &mut Harness<FakeShell>, mods: Mods| {
        h.update(move |s, tx| modifiers_changed(s, mods, tx));
        h.state().ui.shortcut_reveal_due_ms.is_some()
    };
    assert!(!step(&mut h, command()));
    assert!(step(&mut h, Mods { shift: true, ..command() }));
    assert!(!step(&mut h, command()));
}

/// ts: a later keydown without Command clears a stuck Meta hold
#[test]
fn a_later_keydown_without_command_clears_a_stuck_meta_hold() {
    let required = [vec![Meta]];
    let held = held_modifiers(Mods::default(), DARWIN, &tracked_modifiers_from_sets(&required));
    assert!(!complete_held_modifier_set(&held, &required));
}
