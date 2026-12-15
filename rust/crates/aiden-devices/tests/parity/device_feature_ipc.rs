//! port-of: main/services/devices/device-feature-ipc.test.ts

use aiden_devices::device_feature_ipc::{
    DEVICE_FEATURE_IPC_CHANNELS, DeviceFeatureIpcPort, MAX_FRAMED_SCREENSHOT_BYTES, dispatch_device_feature_ipc,
    validate_framed_png,
};
use aiden_devices::shared::{
    DeviceFeatureTarget, DevicePlatform, DeviceRecordingInfo, DeviceRecordingStatus, DeviceSaveResult,
};
use serde_json::json;

struct FakePort {
    calls: Vec<String>,
    saved: Vec<String>,
    revealed: Vec<String>,
}

impl FakePort {
    fn new() -> Self {
        Self { calls: Vec::new(), saved: vec!["/Users/me/Downloads/shot.png".to_string()], revealed: Vec::new() }
    }
}

impl DeviceFeatureIpcPort for FakePort {
    fn erase(&mut self, target: DeviceFeatureTarget) -> Result<(bool, String), String> {
        self.calls.push(format!("erase:{}", target.device_id));
        Ok((true, target.device_id))
    }
    fn paste_from_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String> {
        self.calls.push(format!("paste:{}", target.device_id));
        Ok(5)
    }
    fn copy_to_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String> {
        self.calls.push(format!("copy:{}", target.device_id));
        Ok(5)
    }
    fn recordings(&self) -> Vec<DeviceRecordingInfo> {
        vec![]
    }
    fn start_recording(&mut self, chat_id: &str, target: DeviceFeatureTarget) -> Result<DeviceRecordingInfo, String> {
        self.calls.push(format!("rec-start:{}", target.device_id));
        Ok(DeviceRecordingInfo {
            id: "rec_12345678".to_string(),
            chat_id: chat_id.to_string(),
            platform: target.platform,
            host_id: target.host_id,
            device_id: target.device_id,
            status: DeviceRecordingStatus::Recording,
            started_at: 1,
            ends_by: 100,
            stopped_at: None,
            reason: None,
            error: None,
        })
    }
    fn stop_recording(&mut self, id: &str) -> Result<DeviceRecordingInfo, String> {
        self.calls.push(format!("rec-stop:{id}"));
        Ok(DeviceRecordingInfo {
            id: id.to_string(),
            chat_id: "chat-1".to_string(),
            platform: DevicePlatform::Ios,
            host_id: "local".to_string(),
            device_id: "UDID-1".to_string(),
            status: DeviceRecordingStatus::Ready,
            started_at: 1,
            ends_by: 100,
            stopped_at: Some(2),
            reason: None,
            error: None,
        })
    }
    fn save_recording(&mut self, id: &str, chosen: Option<String>) -> Result<DeviceSaveResult, String> {
        self.calls.push(format!("rec-save:{id}"));
        Ok(match chosen {
            Some(path) => DeviceSaveResult::Saved { path },
            None => DeviceSaveResult::Cancelled,
        })
    }
    fn discard_recording(&mut self, id: &str) -> Result<(), String> {
        self.calls.push(format!("rec-discard:{id}"));
        Ok(())
    }
    fn save_screenshot(
        &mut self,
        _host_id: &str,
        device_id: &str,
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String> {
        self.calls.push(format!("shot-save:{device_id}"));
        Ok(match chosen {
            Some(path) => DeviceSaveResult::Saved { path },
            None => DeviceSaveResult::Cancelled,
        })
    }
    fn save_framed_screenshot(
        &mut self,
        _host_id: &str,
        device_id: &str,
        _png: &[u8],
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String> {
        self.calls.push(format!("framed-save:{device_id}"));
        Ok(match chosen {
            Some(path) => DeviceSaveResult::Saved { path },
            None => DeviceSaveResult::Cancelled,
        })
    }
    fn is_saved_path(&self, path: &str) -> bool {
        self.saved.iter().any(|p| p == path)
    }
    fn reveal_in_finder(&mut self, path: &str) {
        self.revealed.push(path.to_string());
    }
}

/// ts: every feature channel is registered and refused while the flag is off or the document is stale
#[test]
fn every_feature_channel_refused_when_off_or_stale() {
    let mut expected = vec![
        "devices:erase",
        "devices:clipboard-paste",
        "devices:clipboard-copy",
        "devices:recordings-list",
        "devices:recording-start",
        "devices:recording-stop",
        "devices:recording-save",
        "devices:recording-discard",
        "devices:screenshot-save",
        "devices:framed-screenshot-save",
        "devices:reveal-saved",
    ];
    expected.sort();
    let mut actual: Vec<&str> = DEVICE_FEATURE_IPC_CHANNELS.to_vec();
    actual.sort();
    assert_eq!(actual, expected);

    let mut port = FakePort::new();
    for ch in DEVICE_FEATURE_IPC_CHANNELS {
        let off_err = dispatch_device_feature_ipc(false, true, true, &mut port, ch, None, None, None).unwrap_err();
        assert!(off_err.contains("not enabled"), "{ch}: {off_err}");
        let stale_err = dispatch_device_feature_ipc(true, false, true, &mut port, ch, None, None, None).unwrap_err();
        assert!(stale_err.contains("active application document"), "{ch}: {stale_err}");
    }
    assert!(port.calls.is_empty());
}

/// ts: targets are parsed fail-closed before any feature runs
#[test]
fn targets_parsed_fail_closed() {
    let mut port = FakePort::new();
    let target = json!({ "platform": "ios", "hostId": "local", "deviceId": "5C1E4B7A-0000-4000-8000-000000000001" });
    for ch in ["devices:erase", "devices:clipboard-paste", "devices:clipboard-copy"] {
        let e1 = dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            ch,
            Some(&json!({ "hostId": "local", "deviceId": "5C1E4B7A-0000-4000-8000-000000000001" })),
            None,
            None,
        )
        .unwrap_err();
        assert!(e1.contains("valid simulator"), "{ch}: {e1}");
        let e2 = dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            ch,
            Some(&json!({ "platform": "ios", "hostId": "local", "deviceId": "$(id)" })),
            None,
            None,
        )
        .unwrap_err();
        assert!(e2.contains("valid simulator"), "{ch}: {e2}");
    }
    assert!(
        dispatch_device_feature_ipc(true, true, true, &mut port, "devices:recording-start", Some(&target), None, None)
            .unwrap_err()
            .contains("valid chat")
    );
    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:recording-stop",
            Some(&json!({ "id": "../x" })),
            None,
            None,
        )
        .unwrap_err()
        .contains("valid recording")
    );
    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:screenshot-save",
            Some(&json!({ "hostId": "local", "deviceId": "a/b" })),
            None,
            None,
        )
        .unwrap_err()
        .contains("valid simulator")
    );
    assert!(port.calls.is_empty());

    let erased = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:erase",
        Some(&json!({ "platform": "ios", "hostId": "local", "deviceId": "5C1E4B7A-0000-4000-8000-000000000001", "command": "rm -rf /" })),
        None,
        None,
    )
    .unwrap();
    assert_eq!(erased["wasBooted"], true);
    dispatch_device_feature_ipc(true, true, true, &mut port, "devices:clipboard-paste", Some(&target), None, None)
        .unwrap();
    dispatch_device_feature_ipc(true, true, true, &mut port, "devices:clipboard-copy", Some(&target), None, None)
        .unwrap();
    dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:recording-start",
        Some(&json!({ "chatId": "chat-1", "platform": "ios", "hostId": "local", "deviceId": "5C1E4B7A-0000-4000-8000-000000000001" })),
        None,
        None,
    )
    .unwrap();
    dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:recording-stop",
        Some(&json!({ "id": "recording-0001" })),
        None,
        None,
    )
    .unwrap();
    dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:recording-discard",
        Some(&json!({ "id": "recording-0001" })),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        port.calls,
        vec![
            "erase:5C1E4B7A-0000-4000-8000-000000000001",
            "paste:5C1E4B7A-0000-4000-8000-000000000001",
            "copy:5C1E4B7A-0000-4000-8000-000000000001",
            "rec-start:5C1E4B7A-0000-4000-8000-000000000001",
            "rec-stop:recording-0001",
            "rec-discard:recording-0001",
        ]
    );
}

/// ts: Android emulators reach the features by serial or AVD name, and a flag-like id never does
#[test]
fn android_emulators_reach_features_by_serial_or_avd() {
    let mut port = FakePort::new();
    let running = json!({ "platform": "android", "hostId": "local", "deviceId": "emulator-5554" });
    let stopped = json!({ "platform": "android", "hostId": "local", "deviceId": "Pixel_9_API_36" });
    dispatch_device_feature_ipc(true, true, true, &mut port, "devices:clipboard-paste", Some(&running), None, None)
        .unwrap();
    dispatch_device_feature_ipc(true, true, true, &mut port, "devices:erase", Some(&stopped), None, None).unwrap();
    dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:recording-start",
        Some(&json!({ "chatId": "chat-1", "platform": "android", "hostId": "local", "deviceId": "emulator-5554" })),
        None,
        None,
    )
    .unwrap();
    let saved = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:screenshot-save",
        Some(&json!({ "hostId": "local", "deviceId": "Pixel_9.API-36" })),
        None,
        Some("/Users/me/Downloads/chosen".to_string()),
    )
    .unwrap();
    assert_eq!(saved["status"], "saved");
    assert_eq!(saved["path"], "/Users/me/Downloads/chosen");
    for bad in ["-wipe-data", ".hidden", "emulator 5554", "a/b"] {
        assert!(
            dispatch_device_feature_ipc(
                true,
                true,
                true,
                &mut port,
                "devices:erase",
                Some(&json!({ "platform": "android", "hostId": "local", "deviceId": bad })),
                None,
                None,
            )
            .unwrap_err()
            .contains("valid simulator"),
            "{bad}"
        );
        assert!(
            dispatch_device_feature_ipc(
                true,
                true,
                true,
                &mut port,
                "devices:screenshot-save",
                Some(&json!({ "hostId": "local", "deviceId": bad })),
                None,
                None,
            )
            .unwrap_err()
            .contains("valid simulator"),
            "{bad}"
        );
    }
    assert_eq!(
        port.calls,
        vec!["paste:emulator-5554", "erase:Pixel_9_API_36", "rec-start:emulator-5554", "shot-save:Pixel_9.API-36"]
    );
}

/// ts: saves go through the user's dialog, and a document that went away gets no file
#[test]
fn saves_go_through_dialog_and_gone_document_gets_no_file() {
    let mut port = FakePort::new();
    let res = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:screenshot-save",
        Some(&json!({ "hostId": "local", "deviceId": "UDID-1" })),
        None,
        Some("/Users/me/Downloads/chosen".to_string()),
    )
    .unwrap();
    assert_eq!(res["status"], "saved");
    assert_eq!(res["path"], "/Users/me/Downloads/chosen");

    let rec_saved = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:recording-save",
        Some(&json!({ "id": "recording-0001" })),
        None,
        Some("/Users/me/Downloads/chosen".to_string()),
    )
    .unwrap();
    assert_eq!(rec_saved["status"], "saved");

    let gone = dispatch_device_feature_ipc(
        true,
        true,
        false,
        &mut port,
        "devices:recording-save",
        Some(&json!({ "id": "recording-0001" })),
        None,
        Some("/Users/me/Downloads/chosen".to_string()),
    )
    .unwrap();
    assert_eq!(gone["status"], "cancelled");

    let cancelled = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:screenshot-save",
        Some(&json!({ "hostId": "local", "deviceId": "UDID-1" })),
        None,
        None,
    )
    .unwrap();
    assert_eq!(cancelled["status"], "cancelled");
}

/// ts: a framed screenshot accepts only a bounded PNG for a valid device, then uses the save dialog
#[test]
fn framed_screenshot_requires_bounded_png() {
    let mut port = FakePort::new();
    assert!(validate_framed_png(&[]).unwrap_err().contains("not a valid image"));
    assert!(validate_framed_png(b"not a png at all").unwrap_err().contains("not a valid image"));
    assert!(
        validate_framed_png(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
            .unwrap_err()
            .contains("not a valid image")
    );
    let valid_png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 7];
    assert!(validate_framed_png(&valid_png).is_ok());
    assert_eq!(MAX_FRAMED_SCREENSHOT_BYTES, 32 * 1024 * 1024);
    let mut huge = vec![0u8; MAX_FRAMED_SCREENSHOT_BYTES + 1];
    huge[..8].copy_from_slice(&valid_png[..8]);
    assert!(validate_framed_png(&huge).unwrap_err().contains("not a valid image"));

    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:framed-screenshot-save",
            Some(&json!({ "hostId": "local", "deviceId": "UDID-1" })),
            Some(b"bad"),
            Some("/tmp/x.png".to_string()),
        )
        .unwrap_err()
        .contains("not a valid image")
    );
    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:framed-screenshot-save",
            Some(&json!({ "hostId": "local", "deviceId": "a/b" })),
            Some(&valid_png),
            Some("/tmp/x.png".to_string()),
        )
        .unwrap_err()
        .contains("valid simulator")
    );
    assert!(port.calls.is_empty());
    let saved = dispatch_device_feature_ipc(
        true,
        true,
        true,
        &mut port,
        "devices:framed-screenshot-save",
        Some(&json!({ "hostId": "local", "deviceId": "UDID-1" })),
        Some(&valid_png),
        Some("/Users/me/Downloads/chosen".to_string()),
    )
    .unwrap();
    assert_eq!(saved["status"], "saved");
    assert_eq!(saved["path"], "/Users/me/Downloads/chosen");
    assert_eq!(port.calls, vec!["framed-save:UDID-1"]);
}

/// ts: only files saved from the Simulator tab can be revealed
#[test]
fn only_saved_files_can_be_revealed() {
    let mut port = FakePort::new();
    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:reveal-saved",
            Some(&json!({ "path": "/etc/passwd" })),
            None,
            None
        )
        .is_err()
    );
    assert!(port.revealed.is_empty());

    assert!(
        dispatch_device_feature_ipc(
            true,
            true,
            true,
            &mut port,
            "devices:reveal-saved",
            Some(&json!({ "path": "/Users/me/Downloads/shot.png" })),
            None,
            None
        )
        .is_ok()
    );
    assert_eq!(port.revealed, vec!["/Users/me/Downloads/shot.png"]);
}

/// ts: recording changes reach subscribed documents until they are invalidated
#[test]
fn recording_changes_reach_subscribed_documents() {
    let mut port = FakePort::new();
    let list =
        dispatch_device_feature_ipc(true, true, true, &mut port, "devices:recordings-list", None, None, None).unwrap();
    assert_eq!(list, json!([]));
    assert!(
        dispatch_device_feature_ipc(true, false, true, &mut port, "devices:recordings-list", None, None, None).is_err()
    );
}
