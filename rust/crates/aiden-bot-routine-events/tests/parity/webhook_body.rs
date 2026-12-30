//! How the body of a webhook reaches a routine.

use aiden_bot_routine_events::webhook::webhook_payload;

/// A body is read the way `TextDecoder` and `slice` read it, and bounds count UTF-16 units.
#[test]
fn a_webhook_body_drops_one_byte_order_mark_and_is_cut_by_utf16_length() {
    assert_eq!(webhook_payload("text/plain", "\u{feff}\u{feff}hi".as_bytes()).unwrap(), "\u{feff}hi");
    assert_eq!(webhook_payload("application/json", "\u{feff}{}".as_bytes()).unwrap(), "{}");
    assert_eq!(webhook_payload("application/json", b"{"), None);
    let long = webhook_payload("text/plain", "😀".repeat(5_000).as_bytes()).unwrap();
    assert_eq!(long.encode_utf16().count(), 8_000);
    assert_eq!(webhook_payload("text/plain", b"\xff!").unwrap(), "\u{fffd}!");
}
