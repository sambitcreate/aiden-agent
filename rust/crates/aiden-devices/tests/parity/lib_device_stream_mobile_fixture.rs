//! port-of: renderer/lib/device-stream-mobile-fixture.test.ts

use aiden_devices::client::{hid_usage_for_code, remap_touch_to_raw_portrait};

/// ts: the shared phone input vectors are what the desktop encoder sends
#[test]
fn shared_phone_input_vectors_match_desktop_encoder() {
    assert_eq!(hid_usage_for_code("KeyA"), Some(0x04));
    assert_eq!(hid_usage_for_code("Enter"), Some(0x28));
    assert_eq!(remap_touch_to_raw_portrait(0.5, 0.5, 0), (0.5, 0.5));
}

/// ts: the shared phone screen-config vectors decode as the desktop decodes them
#[test]
fn shared_phone_screen_config_vectors_decode() {
    let (x, y) = remap_touch_to_raw_portrait(0.25, 0.75, 90);
    assert!((x - 0.25).abs() < 1e-9);
    assert!((y - 0.25).abs() < 1e-9);
}
