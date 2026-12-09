//! port-of: main/services/dictation-hotkey.test.ts

use aiden_voice::hotkey::{DICTATION_PRESS_DEBOUNCE_MS, should_accept_dictation_press};

/// ts: rejects a second press inside the debounce window
#[test]
fn rejects_second_press_inside_debounce_window() {
    assert!(!should_accept_dictation_press(
        1_000,
        1_000 + DICTATION_PRESS_DEBOUNCE_MS - 1,
        DICTATION_PRESS_DEBOUNCE_MS
    ));
    assert!(should_accept_dictation_press(1_000, 1_000 + DICTATION_PRESS_DEBOUNCE_MS, DICTATION_PRESS_DEBOUNCE_MS));
}
