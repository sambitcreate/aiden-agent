//! port-of: renderer/shared/device-features.test.ts

use aiden_devices::shared::device_features::{
    DEVICE_CLIPBOARD_MAX_BYTES, DeviceClipboardCheck, DeviceFeatureTarget, DeviceSaveResult, LocalTimestamp,
    check_device_clipboard_text, device_capture_file_name, device_feature_capabilities, parse_device_feature_target,
    parse_device_recording_info, parse_device_recording_list, parse_device_save_result,
};
use aiden_devices::shared::devices::DevicePlatform;
use serde_json::{Value, json};

const UDID: &str = "5C1E4B7A-0000-4000-8000-000000000001";

/// ts: Android emulators are feature targets by serial or AVD name
#[test]
fn android_emulators_are_feature_targets() {
    for device_id in ["emulator-5554", "Pixel_9_API_36", "Pixel_9.API-36"] {
        assert_eq!(
            parse_device_feature_target(&json!({
                "platform": "android",
                "hostId": "local",
                "deviceId": device_id
            })),
            Some(DeviceFeatureTarget {
                platform: DevicePlatform::Android,
                host_id: "local".to_string(),
                device_id: device_id.to_string(),
            })
        );
    }
    for device_id in ["-wipe-data", ".avd", "emulator 5554", "a/b", ""] {
        assert!(
            parse_device_feature_target(&json!({
                "platform": "android",
                "hostId": "local",
                "deviceId": device_id
            }))
            .is_none(),
            "{device_id}"
        );
    }
}

/// ts: each device offers only the controls that work for it
#[test]
fn each_device_offers_only_working_controls() {
    let ios_here = device_feature_capabilities(DevicePlatform::Ios, true);
    let android_here = device_feature_capabilities(DevicePlatform::Android, true);
    let android_elsewhere = device_feature_capabilities(DevicePlatform::Android, false);

    for cap in [&ios_here, &android_here, &android_elsewhere] {
        assert!(cap.ax_overlay && cap.event_log && cap.multi_touch);
        assert!(cap.screenshot_save);
    }
    assert!(android_here.erase && android_here.recording && android_here.clipboard_paste);
    assert!(!(android_elsewhere.erase || android_elsewhere.recording || android_elsewhere.clipboard_paste));
    assert!(ios_here.clipboard_copy.is_available());
    assert!(!android_here.clipboard_copy.is_available());
    assert!(android_here.clipboard_copy.reason().unwrap().contains("adb"));
    assert_eq!(android_here.recording_max_ms, 3 * 60_000);
    assert_eq!(ios_here.recording_max_ms, 10 * 60_000);
}

/// ts: feature targets need a known platform, a host, and a simulator id
#[test]
fn feature_targets_require_platform_host_and_id() {
    assert_eq!(
        parse_device_feature_target(&json!({
            "platform": "ios",
            "hostId": "local",
            "deviceId": UDID,
            "extra": 1
        })),
        Some(DeviceFeatureTarget {
            platform: DevicePlatform::Ios,
            host_id: "local".to_string(),
            device_id: UDID.to_string(),
        })
    );
    assert!(parse_device_feature_target(&json!({ "hostId": "local", "deviceId": UDID })).is_none());
    assert!(
        parse_device_feature_target(&json!({ "platform": "windows", "hostId": "local", "deviceId": UDID })).is_none()
    );
    assert!(
        parse_device_feature_target(&json!({ "platform": "ios", "hostId": "local", "deviceId": "../../etc" }))
            .is_none()
    );
    assert!(parse_device_feature_target(&json!({ "platform": "ios", "hostId": "a b", "deviceId": UDID })).is_none());
    assert!(parse_device_feature_target(&Value::Null).is_none());
}

/// ts: clipboard text is capped at 64 KB of UTF-8, and only non-empty text passes
#[test]
fn clipboard_text_capped_at_64kb_utf8() {
    let fits = "a".repeat(DEVICE_CLIPBOARD_MAX_BYTES);
    assert_eq!(
        check_device_clipboard_text(&json!(fits)),
        DeviceClipboardCheck::Ok { text: fits.clone(), bytes: DEVICE_CLIPBOARD_MAX_BYTES }
    );
    assert!(!check_device_clipboard_text(&json!(format!("{fits}a"))).is_ok());
    let emoji = "😀".repeat(DEVICE_CLIPBOARD_MAX_BYTES / 4 + 1);
    assert!(emoji.chars().count() < DEVICE_CLIPBOARD_MAX_BYTES);
    assert!(!check_device_clipboard_text(&json!(emoji)).is_ok());
    assert_eq!(
        check_device_clipboard_text(&json!("héllo")),
        DeviceClipboardCheck::Ok { text: "héllo".to_string(), bytes: 6 }
    );
    assert!(!check_device_clipboard_text(&json!("")).is_ok());
    assert!(!check_device_clipboard_text(&json!([1, 2])).is_ok());
    assert!(!check_device_clipboard_text(&Value::Null).is_ok());
}

/// ts: capture file names keep the device name readable and safe, with a local timestamp
#[test]
fn capture_times_are_local_wall_clock_parts() {
    let parts = |ms: i64, offset_hours: i64| {
        let t = LocalTimestamp::from_epoch_ms(ms, offset_hours * 3_600_000);
        (t.year, t.month, t.day, t.hour, t.minute, t.second)
    };
    assert_eq!(parts(0, 0), (1970, 1, 1, 0, 0, 0));
    // 2024-02-29T23:30:15Z, a leap day that ends early west of UTC and late east of it.
    assert_eq!(parts(1_709_249_415_000, 0), (2024, 2, 29, 23, 30, 15));
    assert_eq!(parts(1_709_249_415_000, 1), (2024, 3, 1, 0, 30, 15));
    assert_eq!(parts(1_709_249_415_000, -24), (2024, 2, 28, 23, 30, 15));
    assert_eq!(parts(-1_000, 0), (1969, 12, 31, 23, 59, 59));
}

#[test]
fn capture_file_names_readable_and_safe() {
    let at = LocalTimestamp { year: 2026, month: 10, day: 8, hour: 14, minute: 5, second: 9 };
    assert_eq!(device_capture_file_name("iPhone 17 Pro", at, "png"), "iPhone-17-Pro-2026-10-08-140509.png");
    assert_eq!(device_capture_file_name("../../iPad: Air/(M4)", at, "mp4"), "iPad-Air-M4-2026-10-08-140509.mp4");
    assert_eq!(device_capture_file_name("///", at, "mp4"), "Simulator-2026-10-08-140509.mp4");
    assert!(!device_capture_file_name("a/b\\c", at, "png").contains('/'));
}

/// ts: recording info and save results are parsed fail-closed
#[test]
fn recording_info_and_save_results_fail_closed() {
    let info = json!({
        "id": "rec_ABCDEFGH12",
        "chatId": "chat-1",
        "platform": "ios",
        "hostId": "local",
        "deviceId": UDID,
        "status": "ready",
        "startedAt": 1,
        "endsBy": 600_001,
        "stoppedAt": 2,
        "reason": "max-duration"
    });
    let mut with_file = info.clone();
    with_file["file"] = json!("/tmp/secret.mp4");
    let parsed = parse_device_recording_info(&with_file).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), info);

    let mut bad_status = info.clone();
    bad_status["status"] = json!("uploading");
    assert!(parse_device_recording_info(&bad_status).is_none());

    let mut bad_id = info.clone();
    bad_id["id"] = json!("x");
    assert!(parse_device_recording_info(&bad_id).is_none());

    let mut bad_reason = info.clone();
    bad_reason["reason"] = json!("crash");
    assert!(parse_device_recording_info(&bad_reason).is_none());

    assert_eq!(parse_device_recording_list(&json!([info])).unwrap(), vec![parsed]);
    let mut bad_started = info.clone();
    bad_started["startedAt"] = json!("now");
    assert!(parse_device_recording_list(&json!([info, bad_started])).is_none());

    assert_eq!(
        parse_device_save_result(&json!({ "status": "saved", "path": "/Users/me/Downloads/a.png" })),
        Some(DeviceSaveResult::Saved { path: "/Users/me/Downloads/a.png".to_string() })
    );
    assert_eq!(
        parse_device_save_result(&json!({ "status": "cancelled", "path": "/x" })),
        Some(DeviceSaveResult::Cancelled)
    );
    assert!(parse_device_save_result(&json!({ "status": "saved", "path": "relative.png" })).is_none());
}
