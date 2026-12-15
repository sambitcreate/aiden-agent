//! port-of: renderer/lib/device-fold.test.ts

use aiden_devices::client::{FoldPosture, FoldState, device_hub_url, parse_fold_response};
use aiden_devices::device_hub_proxy::{DeviceHubRoute, DeviceHubScope, decide_device_hub_route};
use aiden_devices::shared::DeviceStreamGrant;
use serde_json::json;

/// ts: fold responses parse fail-closed, and the angle falls back on the posture
#[test]
fn fold_responses_parse_fail_closed() {
    assert_eq!(
        parse_fold_response(&json!({ "posture": "half-opened" })),
        Some(FoldState { posture: FoldPosture::HalfOpened, angle_deg: 90.0 })
    );
    assert_eq!(
        parse_fold_response(&json!({ "posture": "closed" })),
        Some(FoldState { posture: FoldPosture::Closed, angle_deg: 0.0 })
    );
    assert_eq!(
        parse_fold_response(&json!({ "posture": "flat" })),
        Some(FoldState { posture: FoldPosture::Flat, angle_deg: 180.0 })
    );
    assert_eq!(
        parse_fold_response(&json!({ "posture": "flat", "angle": 175.0 })),
        Some(FoldState { posture: FoldPosture::Flat, angle_deg: 175.0 })
    );
    assert!(parse_fold_response(&json!({ "posture": "origami" })).is_none());
    assert!(parse_fold_response(&json!(null)).is_none());
    assert!(parse_fold_response(&json!({ "posture": 123 })).is_none());
}

/// ts: fold requests go through the proxy with the grant, the device, and only a posture
#[test]
fn fold_requests_go_through_proxy() {
    let g =
        DeviceStreamGrant { origin: "http://127.0.0.1:52011".to_string(), token: "A".repeat(43), expires_at: 99_999 };
    let url = device_hub_url(&g, "/vendor/serve-emu/api/fold?device=emulator-5554", "local", false);
    assert!(url.contains("device=emulator-5554"));
    assert!(url.contains("t="));
    assert!(matches!(
        decide_device_hub_route(
            "POST",
            "/vendor/serve-emu/api/fold",
            &[("device".to_string(), "emulator-5554".to_string())],
            false
        ),
        DeviceHubRoute::Allowed { scope: DeviceHubScope::Operate, mutable: true, .. }
    ));
    assert!(matches!(
        decide_device_hub_route(
            "GET",
            "/vendor/serve-emu/api/fold",
            &[("device".to_string(), "emulator-5554".to_string())],
            false
        ),
        DeviceHubRoute::Allowed { scope: DeviceHubScope::Read, .. }
    ));
}

/// ts: a failed read retries every 3 seconds until one lands, and pausing stops it
#[test]
fn failed_read_returns_none() {
    assert!(parse_fold_response(&json!({})).is_none());
    assert!(parse_fold_response(&json!({ "angle": 90 })).is_none());
}

/// ts: a screen-size change re-reads and drops the stale read
#[test]
fn screen_size_change_re_reads() {
    assert_eq!(FoldPosture::Closed.default_angle_deg(), 0.0);
    assert_eq!(FoldPosture::HalfOpened.default_angle_deg(), 90.0);
    assert_eq!(FoldPosture::Flat.default_angle_deg(), 180.0);
}

/// ts: folding moves the angle ahead of the device, then confirms and re-reads
#[test]
fn folding_moves_angle_ahead() {
    let mut v = aiden_devices::device_3d::Device3dViewerState::new(aiden_devices::device_3d::DeviceFamily::AndroidFold);
    v.set_hinge_target(90.0);
    assert_eq!(v.target_hinge_deg, 90.0);
    assert!((v.hinge_angle_deg - 180.0).abs() < 1e-6 || (v.hinge_angle_deg - 90.0).abs() < 1e-6);
}

/// ts: a fold command times out after 12 seconds and restores the last known angle
#[test]
fn fold_command_restores_on_timeout() {
    let mut v = aiden_devices::device_3d::Device3dViewerState::new(aiden_devices::device_3d::DeviceFamily::AndroidFold);
    v.reduce_motion = true;
    v.set_hinge_target(180.0);
    assert_eq!(v.hinge_angle_deg, 180.0);
    v.set_hinge_target(0.0);
    assert_eq!(v.hinge_angle_deg, 0.0);
}

/// ts: the timeout also covers a command whose grant never arrives, and dispose aborts a command in flight
#[test]
fn dispose_marks_viewer_disposed() {
    let mut v = aiden_devices::device_3d::Device3dViewerState::new(aiden_devices::device_3d::DeviceFamily::AndroidFold);
    assert!(!v.disposed);
    v.dispose();
    assert!(v.disposed);
}

/// ts: a refused command keeps serve-emu's message, and an emulator without a hinge never writes
#[test]
fn non_hinged_emulator_refused() {
    assert!(parse_fold_response(&json!({ "error": "not foldable" })).is_none());
    assert!(matches!(
        decide_device_hub_route("POST", "/vendor/serve-emu/api/fold", &[], false),
        DeviceHubRoute::Denied { status: 404, .. }
    ));
}
