//! port-of: renderer/lib/ghostty-terminal/keyCodes.test.ts

use aiden_terminal::{KeyPress, consumed_mods, unshifted_codepoint};

/// ts: ghosttyConsumedMods only consumes a lone Shift producing a character
#[test]
fn consumed_mods_only_consumes_a_lone_shift_producing_a_character() {
    let shifted = KeyPress { key: "@", shift: true, ..KeyPress::default() };
    assert_eq!(consumed_mods(&shifted), 1);
    assert_eq!(consumed_mods(&KeyPress { ctrl: true, ..shifted }), 0);
    assert_eq!(consumed_mods(&KeyPress { key: "Tab", ..shifted }), 0);
    assert_eq!(consumed_mods(&KeyPress { key: " ", ..shifted }), 1);
}

/// ts: ghosttyUnshiftedCodepoint provides the logical base character
#[test]
fn unshifted_codepoint_provides_the_logical_base_character() {
    let press = |key, shift| KeyPress { key, shift, ..KeyPress::default() };
    assert_eq!(unshifted_codepoint(&press("c", false)), u32::from('c'));
    assert_eq!(unshifted_codepoint(&press("C", true)), u32::from('c'));
    assert_eq!(unshifted_codepoint(&press("!", true)), u32::from('1'));
    assert_eq!(unshifted_codepoint(&press("Enter", false)), 0);
}
