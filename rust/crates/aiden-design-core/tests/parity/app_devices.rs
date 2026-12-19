//! port-of: renderer/shared/design-canvas/app-devices.test.ts

use aiden_design_core::app_devices::{APP_DEVICE_NAMES, AppDevice, device_bucket, is_app_device, is_app_device_value};
use aiden_json::json;

/// ts: deviceBucket splits viewport widths at 480, 1023 and 1439
#[test]
fn device_bucket_splits_viewport_widths_at_480_1023_and_1439() {
    let cases = [
        (200.0, AppDevice::Phone),
        (390.0, AppDevice::Phone),
        (480.0, AppDevice::Phone),
        (481.0, AppDevice::Tablet),
        (768.0, AppDevice::Tablet),
        (1023.0, AppDevice::Tablet),
        (1024.0, AppDevice::Laptop),
        (1280.0, AppDevice::Laptop),
        (1439.0, AppDevice::Laptop),
        (1440.0, AppDevice::Desktop),
        (3840.0, AppDevice::Desktop),
    ];
    for (width, bucket) in cases {
        assert_eq!(device_bucket(width), bucket, "{width}");
    }
}

/// ts: each preset's own width falls in its own bucket
#[test]
fn each_presets_own_width_falls_in_its_own_bucket() {
    for name in APP_DEVICE_NAMES {
        assert_eq!(device_bucket(name.preset().width as f64), name);
    }
}

/// ts: isAppDevice accepts the four names only
#[test]
fn is_app_device_accepts_the_four_names_only() {
    assert!(is_app_device("phone"));
    assert!(is_app_device("desktop"));
    assert!(!is_app_device("watch"));
    assert!(!is_app_device_value(Some(&json!(390))));
    assert!(!is_app_device_value(None));
}
