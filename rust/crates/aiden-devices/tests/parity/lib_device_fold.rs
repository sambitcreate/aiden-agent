//! port-of: renderer/lib/device-fold.test.ts
//!
//! Port of `renderer/lib/device-fold.test.ts`. The TS controller owns its requests and timers; here
//! the host runs the request each id names and calls `poll` with the time.

use aiden_devices::client::{
    ANDROID_FOLD_RETRY_MS, ANDROID_FOLD_TIMEOUT_MS, AndroidFoldController, AndroidFoldSnapshot, AndroidFoldState,
    FoldPosture, android_fold_angle, android_fold_body, android_fold_url, parse_fold_response,
    read_android_fold_response,
};
use aiden_devices::shared::DeviceStreamGrant;
use serde_json::{Value, json};

const OPEN: AndroidFoldState =
    AndroidFoldState { supported: true, posture: Some(FoldPosture::Opened), hinge_angle: Some(180.0) };
const CLOSED: AndroidFoldState =
    AndroidFoldState { supported: true, posture: Some(FoldPosture::Closed), hinge_angle: Some(0.0) };
const FLAT: AndroidFoldState = AndroidFoldState { supported: false, posture: None, hinge_angle: None };

fn open_payload(key: &str, value: Value) -> Value {
    let mut fold = json!({ "supported": true, "posture": "opened", "hingeAngle": 180 });
    fold[key] = value;
    json!({ "ok": true, "fold": fold })
}

fn snapshot(fold: AndroidFoldState, angle: f64, pending: bool, error: Option<&str>) -> AndroidFoldSnapshot {
    AndroidFoldSnapshot { fold: Some(fold), angle: Some(angle), pending, error: error.map(str::to_owned) }
}

/// A controller that has read `fold`.
fn watching(fold: AndroidFoldState) -> AndroidFoldController {
    let mut controller = AndroidFoldController::default();
    let read = controller.watch().unwrap();
    controller.finish_read(read, Ok(fold), 0);
    controller
}

/// ts: fold responses parse fail-closed, and the angle falls back on the posture
#[test]
fn fold_responses_parse_fail_closed_and_the_angle_falls_back_on_the_posture() {
    assert_eq!(parse_fold_response(&open_payload("supported", json!(true))), Ok(OPEN));
    let flat = json!({ "ok": true, "fold": { "supported": false, "posture": null, "hingeAngle": null } });
    assert_eq!(parse_fold_response(&flat), Ok(FLAT));
    let mut refused = open_payload("supported", json!(true));
    refused["ok"] = json!(false);
    for invalid in [
        Value::Null,
        refused,
        open_payload("posture", json!("sideways")),
        // JSON carries no NaN; a hinge angle that is not a number is refused the same way.
        open_payload("hingeAngle", json!("NaN")),
        open_payload("supported", json!("yes")),
    ] {
        let error = parse_fold_response(&invalid).unwrap_err();
        assert!(error.contains("Unexpected Android fold response"), "{invalid}: {error}");
    }
    let state = |posture, hinge_angle| AndroidFoldState { supported: true, posture, hinge_angle };
    assert_eq!(android_fold_angle(None), None);
    assert_eq!(android_fold_angle(Some(&FLAT)), None);
    assert_eq!(android_fold_angle(Some(&state(Some(FoldPosture::HalfOpened), Some(90.0)))), Some(90.0));
    assert_eq!(android_fold_angle(Some(&state(Some(FoldPosture::Closed), None))), Some(0.0));
    assert_eq!(android_fold_angle(Some(&state(None, None))), Some(180.0));
}

/// ts: fold requests go through the proxy with the grant, the device, and only a posture
#[test]
fn fold_requests_go_through_the_proxy_with_only_a_posture() {
    let grant = DeviceStreamGrant { origin: "http://127.0.0.1:4100".into(), token: "tok".into(), expires_at: 60_000 };
    assert_eq!(
        android_fold_url(&grant, "local", "emulator-5554"),
        "http://127.0.0.1:4100/vendor/serve-emu/api/fold?device=emulator-5554&t=tok&host=local"
    );
    assert_eq!(android_fold_body(FoldPosture::Closed), r#"{"posture":"closed"}"#);
    assert!(android_fold_url(&grant, "peer:studio", "emulator-5554").contains("host=peer%3Astudio"));
    let closed = json!({ "ok": true, "fold": { "supported": true, "posture": "closed", "hingeAngle": 0 } });
    assert_eq!(read_android_fold_response(200, Some(&closed)), Ok(CLOSED));
    let refused = json!({ "ok": false, "error": "Selected emulator does not support folding" });
    assert_eq!(
        read_android_fold_response(400, Some(&refused)),
        Err("Selected emulator does not support folding".to_owned())
    );
}

/// ts: a failed read retries every 3 seconds until one lands, and pausing stops it
#[test]
fn a_failed_read_retries_until_one_lands_and_pausing_stops_it() {
    let mut controller = AndroidFoldController::default();
    let first = controller.watch().unwrap();
    controller.finish_read(first, Err("adb: device offline".to_owned()), 0);
    assert_eq!(controller.poll(ANDROID_FOLD_RETRY_MS - 1), None);
    let retry = controller.poll(ANDROID_FOLD_RETRY_MS).unwrap();
    controller.finish_read(retry, Ok(OPEN), ANDROID_FOLD_RETRY_MS);
    assert_eq!(*controller.snapshot(), snapshot(OPEN, 180.0, false, None));

    let again = controller.watch().unwrap();
    controller.finish_read(again, Err("offline".to_owned()), ANDROID_FOLD_RETRY_MS);
    controller.pause();
    assert_eq!(controller.poll(ANDROID_FOLD_RETRY_MS * 4), None, "a paused controller stops retrying");
}

/// ts: a screen-size change re-reads and drops the stale read
#[test]
fn a_screen_size_change_rereads_and_drops_the_stale_read() {
    let mut controller = AndroidFoldController::default();
    let stale = controller.watch().unwrap();
    // The fold restarted the encoder at a new size before the first read answered.
    let fresh = controller.watch().unwrap();
    assert!(!controller.is_current(stale));
    controller.finish_read(stale, Ok(OPEN), 0);
    assert_eq!(controller.snapshot().fold, None, "the stale answer is never shown");
    controller.finish_read(fresh, Ok(CLOSED), 0);
    assert_eq!(controller.snapshot().fold, Some(CLOSED));
}

/// ts: folding moves the angle ahead of the device, then confirms and re-reads
#[test]
fn folding_moves_the_angle_ahead_then_confirms_and_rereads() {
    let mut controller = watching(OPEN);
    let write = controller.change(FoldPosture::Closed, 0).unwrap();
    assert_eq!(*controller.snapshot(), snapshot(OPEN, 0.0, true, None));
    // A second command while one is pending is ignored.
    assert_eq!(controller.change(FoldPosture::Opened, 0), None);
    let confirm = controller.finish_write(write, Ok(CLOSED));
    assert!(confirm.is_some(), "the confirmed posture is read back");
    assert_eq!(*controller.snapshot(), snapshot(CLOSED, 0.0, false, None));
    assert_eq!(controller.poll(ANDROID_FOLD_TIMEOUT_MS), None, "the timeout is cleared");
    assert_eq!(controller.snapshot().error, None);
}

/// ts: a fold command times out after 12 seconds and restores the last known angle
#[test]
fn a_fold_command_times_out_and_restores_the_last_known_angle() {
    let mut controller = watching(OPEN);
    let write = controller.change(FoldPosture::Closed, 0).unwrap();
    controller.poll(ANDROID_FOLD_TIMEOUT_MS - 1);
    assert!(controller.is_current(write));
    controller.poll(ANDROID_FOLD_TIMEOUT_MS);
    assert!(!controller.is_current(write));
    assert_eq!(*controller.snapshot(), snapshot(OPEN, 180.0, false, Some("Fold command timed out.")));
}

/// ts: the timeout also covers a command whose grant never arrives, and dispose aborts a command in flight
#[test]
fn the_timeout_covers_a_stuck_grant_and_dispose_aborts_a_command_in_flight() {
    let mut controller = watching(OPEN);
    let stuck = controller.change(FoldPosture::Closed, 0).unwrap();
    let read = controller.poll(ANDROID_FOLD_TIMEOUT_MS).unwrap();
    assert_eq!(*controller.snapshot(), snapshot(OPEN, 180.0, false, Some("Fold command timed out.")));
    // The stuck command answering later changes nothing.
    assert_eq!(controller.finish_write(stuck, Ok(CLOSED)), None);
    // The device can be folded again.
    controller.finish_read(read, Ok(OPEN), ANDROID_FOLD_TIMEOUT_MS);
    let again = controller.change(FoldPosture::Closed, ANDROID_FOLD_TIMEOUT_MS).unwrap();
    controller.dispose();
    assert!(!controller.is_current(again));
    assert_eq!(controller.finish_write(again, Ok(CLOSED)), None, "a disposed controller never reads again");
    assert_eq!(controller.watch(), None);
}

/// ts: a refused command keeps serve-emu's message, and an emulator without a hinge never writes
#[test]
fn a_refused_command_keeps_its_message_and_an_emulator_without_a_hinge_never_writes() {
    let mut controller = watching(OPEN);
    let write = controller.change(FoldPosture::Closed, 0).unwrap();
    let refused = "Emulator did not confirm closed posture";
    controller.finish_write(write, Err(refused.to_owned()));
    assert_eq!(controller.snapshot().error.as_deref(), Some(refused));

    let mut flat = watching(FLAT);
    assert_eq!(flat.change(FoldPosture::Closed, 0), None);
    assert_eq!(flat.snapshot().angle, None);
}
