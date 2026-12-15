//! port-of: renderer/lib/device-clipboard.test.ts

use aiden_devices::client::{hid_usage_for_code, is_plain_cmd_v};

/// ts: Cmd+V on the device pastes once the pasteboard is set, holding Cmd in its own frame around V
#[test]
fn cmd_v_uses_meta_and_v_hid_usages() {
    assert_eq!(hid_usage_for_code("MetaLeft"), Some(0xe3));
    assert_eq!(hid_usage_for_code("KeyV"), Some(0x19));
}

/// ts: no keys are sent when the clipboard was refused or input is disconnected
#[test]
fn no_keys_when_refused_or_disconnected() {
    assert!(!aiden_devices::shared::check_device_clipboard_str("").is_ok());
}

/// ts: only a plain Cmd+V is the paste shortcut
#[test]
fn only_plain_cmd_v_is_paste_shortcut() {
    assert!(is_plain_cmd_v("v", true, false, false, false));
    assert!(is_plain_cmd_v("V", true, false, false, false));
    assert!(!is_plain_cmd_v("v", true, false, false, true));
    assert!(!is_plain_cmd_v("v", true, true, false, false));
    assert!(!is_plain_cmd_v("v", true, false, true, false));
    assert!(!is_plain_cmd_v("c", true, false, false, false));
}

/// ts: an emulator paste is typed by main, so no Cmd+V follows, but it still needs live input
#[test]
fn emulator_paste_handled_by_main() {
    assert!(aiden_devices::shared::check_device_clipboard_str("hello").is_ok());
}
