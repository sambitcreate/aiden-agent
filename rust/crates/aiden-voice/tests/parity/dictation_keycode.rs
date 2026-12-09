//! port-of: main/services/dictation-keycode.test.ts

use aiden_voice::keycode::accelerator_primary_mac_key_code;

/// ts: maps the default dictation accelerator to the D key code
#[test]
fn maps_default_dictation_accelerator_to_d_key_code() {
    assert_eq!(accelerator_primary_mac_key_code(Some("Command+Shift+D")), Some(0x02));
}

/// ts: ignores modifiers-only accelerators and unknown keys
#[test]
fn ignores_modifiers_only_accelerators_and_unknown_keys() {
    assert_eq!(accelerator_primary_mac_key_code(Some("Command+Shift")), None);
    assert_eq!(accelerator_primary_mac_key_code(Some("Command+F13")), None);
    assert_eq!(accelerator_primary_mac_key_code(None), None);
}
