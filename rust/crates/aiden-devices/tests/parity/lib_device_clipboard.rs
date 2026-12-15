//! port-of: renderer/lib/device-clipboard.test.ts
//!
//! Port of `renderer/lib/device-clipboard.test.ts`.

use std::cell::RefCell;

use aiden_devices::client::{is_plain_cmd_v, paste_host_clipboard_to_device};
use aiden_devices::shared::DevicePlatform;

const NO_KEYS: Option<fn(&str, &str)> = None;

/// ts: Cmd+V on the device pastes once the pasteboard is set, holding Cmd in its own frame around V
#[test]
fn cmd_v_pastes_once_the_pasteboard_is_set() {
    let events = RefCell::new(Vec::new());
    let log = |event: String| events.borrow_mut().push(event);
    let result = paste_host_clipboard_to_device(
        DevicePlatform::Ios,
        || {
            log("copy".to_owned());
            Ok(5)
        },
        Some(|code: &str, phase: &str| log(format!("{code}:{phase}"))),
        |ms| {
            assert!(ms > 0);
            log("pause".to_owned());
        },
    );
    assert_eq!(result, Ok(5));
    // Sent in one burst, iOS on a real simulator sometimes saw V before Cmd and typed "v".
    assert_eq!(
        *events.borrow(),
        ["copy", "MetaLeft:down", "pause", "KeyV:down", "pause", "KeyV:up", "pause", "MetaLeft:up"]
    );
}

/// ts: no keys are sent when the clipboard was refused or input is disconnected
#[test]
fn no_keys_are_sent_when_the_clipboard_was_refused_or_input_is_disconnected() {
    let mut keys = Vec::new();
    let refused = paste_host_clipboard_to_device(
        DevicePlatform::Ios,
        || Err("Only text can be pasted to the simulator.".to_owned()),
        Some(|code: &str, _phase: &str| keys.push(code.to_owned())),
        |_| {},
    );
    assert!(refused.unwrap_err().contains("Only text"));
    let disconnected = paste_host_clipboard_to_device(DevicePlatform::Ios, || Ok(1), NO_KEYS, |_| {});
    assert!(disconnected.unwrap_err().contains("not accepting input"));
    assert!(keys.is_empty());
}

/// ts: only a plain Cmd+V is the paste shortcut
#[test]
fn only_a_plain_cmd_v_is_the_paste_shortcut() {
    assert!(is_plain_cmd_v("KeyV", true, false, false, false));
    assert!(!is_plain_cmd_v("KeyV", true, false, false, true));
    assert!(!is_plain_cmd_v("KeyV", false, true, false, false));
    assert!(!is_plain_cmd_v("KeyC", true, false, false, false));
}

/// ts: an emulator paste is typed by main, so no Cmd+V follows, but it still needs live input
#[test]
fn an_emulator_paste_sends_no_keys_but_needs_live_input() {
    let events = RefCell::new(Vec::new());
    let result = paste_host_clipboard_to_device(
        DevicePlatform::Android,
        || {
            events.borrow_mut().push("copy".to_owned());
            Ok(700)
        },
        Some(|code: &str, phase: &str| events.borrow_mut().push(format!("{code}:{phase}"))),
        |_| {},
    );
    assert_eq!(result, Ok(700));
    assert_eq!(*events.borrow(), ["copy"]);
    let disconnected = paste_host_clipboard_to_device(DevicePlatform::Android, || Ok(1), NO_KEYS, |_| {});
    assert!(disconnected.unwrap_err().contains("emulator is not accepting input"));
}
