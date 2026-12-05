//! port-of: renderer/lib/dismiss-key.test.ts

use aiden_composer_core::keys::{DismissKeyEvent, is_composing_key, is_dismiss_key, is_escape_key};

fn key() -> DismissKeyEvent {
    DismissKeyEvent { key: "Escape".to_owned(), key_code: Some(27), ..DismissKeyEvent::default() }
}

/// ts: a plain Escape dismisses
#[test]
fn a_plain_escape_dismisses() {
    assert!(is_dismiss_key(&key()));
    assert!(is_escape_key(&key()));
}

/// ts: Escape that ends an input method's composition never dismisses
#[test]
fn escape_that_ends_an_input_method_s_composition_never_dismisses() {
    for composing in [
        DismissKeyEvent { is_composing: true, ..key() },
        DismissKeyEvent { key_code: Some(229), ..key() },
        DismissKeyEvent { native_is_composing: true, ..key() },
    ] {
        assert!(is_composing_key(&composing));
        assert!(!is_dismiss_key(&composing));
        assert!(!is_escape_key(&composing));
    }
}

/// ts: an Escape something nearer the focus handled is still Escape, but no longer dismisses
#[test]
fn an_escape_something_nearer_the_focus_handled_is_still_escape_but_no_longer_dismisses() {
    let handled = DismissKeyEvent { default_prevented: true, ..key() };
    assert!(is_escape_key(&handled));
    assert!(!is_dismiss_key(&handled));
}

/// ts: other keys are neither
#[test]
fn other_keys_are_neither() {
    for other in ["Esc", "Enter", "Tab", "Process"] {
        let event = DismissKeyEvent { key: other.to_owned(), ..key() };
        assert!(!is_escape_key(&event));
        assert!(!is_dismiss_key(&event));
    }
}
