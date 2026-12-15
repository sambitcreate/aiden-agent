//! port-of: renderer/lib/device-duo-control.test.ts
//!
//! Port of `renderer/lib/device-duo-control.test.ts`.

use std::cell::Cell;

use aiden_devices::client::{
    DUO_CONTROL_TIMEOUT_MS, DUO_PINCH_DEGREES, DuoCommand, DuoControl, DuoControlState, DuoFold, DuoFoldState,
    DuoPinch, DuoPose, DuoRequest, DuoScreen, duo_fold_state, duo_hold_orientation, duo_screen_settled,
};
use aiden_devices::shared::DeviceOrientationValue;

use DeviceOrientationValue::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};
use DuoCommand::{Angle, Pose};

fn idle(error: Option<&str>) -> DuoControlState {
    DuoControlState { pending: false, requested: None, error: error.map(str::to_owned) }
}

fn screen(screen_id: Option<u32>, orientation: DeviceOrientationValue, hinge_angle: Option<f64>) -> DuoScreen {
    DuoScreen { screen_id, orientation, hinge_angle, hinge_pose: None }
}

/// ts: keeps a failed send visible, including a disconnect while draining queued motion
#[test]
fn keeps_a_failed_send_visible_including_while_draining() {
    let connected = Cell::new(false);
    let mut send = |_: &DuoRequest| connected.get();
    let mut queue = DuoControl::default();
    queue.enqueue(Angle(40.0), 0, &mut send);
    assert_eq!(*queue.state(), idle(Some("Device is disconnected.")));
    connected.set(true);
    queue.enqueue(Pose(DuoPose::Book), 0, &mut send);
    connected.set(false);
    queue.enqueue(Angle(60.0), 0, &mut send);
    queue.receive(2, Ok(()), 0, &mut send);
    assert_eq!(*queue.state(), idle(Some("Device is disconnected.")));
}

/// ts: coalesces hinge edits behind acknowledgements and lets a preset replace queued edits
#[test]
fn coalesces_hinge_edits_and_lets_a_preset_replace_queued_edits() {
    let mut sent = Vec::new();
    let mut send = |request: &DuoRequest| {
        sent.push((request.request_id, request.command));
        true
    };
    let mut queue = DuoControl::default();
    for angle in [40.0, 50.0, 60.0] {
        queue.enqueue(Angle(angle), 0, &mut send);
    }
    queue.receive(1, Ok(()), 0, &mut send);
    queue.enqueue(Angle(100.0), 0, &mut send);
    queue.enqueue(Pose(DuoPose::Tent), 0, &mut send);
    queue.receive(2, Ok(()), 0, &mut send);
    queue.receive(3, Ok(()), 0, &mut send);
    assert_eq!(*queue.state(), idle(None));
    assert_eq!(sent, [(1, Angle(40.0)), (2, Angle(60.0)), (3, Pose(DuoPose::Tent))]);
}

/// ts: drops queued commands on failure, timeout and disconnect; late replies cannot acknowledge later work
#[test]
fn drops_queued_commands_on_failure_timeout_and_disconnect() {
    let sent = Cell::new(0);
    let mut send = |_: &DuoRequest| {
        sent.set(sent.get() + 1);
        true
    };
    let mut queue = DuoControl::default();
    queue.enqueue(Angle(90.0), 0, &mut send);
    queue.enqueue(Angle(100.0), 0, &mut send);
    queue.poll(DUO_CONTROL_TIMEOUT_MS);
    assert!(queue.state().error.as_ref().unwrap().contains("timed out"));
    queue.enqueue(Pose(DuoPose::Open), 0, &mut send);
    queue.receive(1, Ok(()), 0, &mut send);
    assert!(queue.state().pending);
    queue.enqueue(Angle(130.0), 0, &mut send);
    queue.receive(2, Err(Some("native refused".to_owned())), 0, &mut send);
    assert_eq!(*queue.state(), idle(Some("native refused")));
    queue.enqueue(Pose(DuoPose::Book), 0, &mut send);
    queue.enqueue(Pose(DuoPose::Closed), 0, &mut send);
    queue.clear(None);
    queue.receive(3, Ok(()), 0, &mut send);
    assert_eq!(sent.get(), 3);
    queue.enqueue(Angle(f64::INFINITY), 0, &mut send);
    queue.enqueue(Angle(181.0), 0, &mut send);
    assert_eq!(sent.get(), 3);
}

/// ts: a pinch drives only a hit device, accumulates past native readback, clamps, and ends once
#[test]
fn a_pinch_drives_only_a_hit_device_accumulates_clamps_and_ends_once() {
    let mut pinch = DuoPinch::default();
    assert!(!pinch.begin(false, 90.0));
    assert_eq!(pinch.move_by(1.0), None);
    assert!(pinch.begin(true, 90.0));
    assert_eq!(pinch.move_by(0.25), Some(90.0 + 0.25 * DUO_PINCH_DEGREES));
    // Native readback lags the fingers; the pinch keeps its own accumulator.
    assert_eq!(pinch.move_by(0.25), Some(90.0 + 0.5 * DUO_PINCH_DEGREES));
    assert_eq!(pinch.move_by(2.0), Some(180.0));
    assert_eq!(pinch.move_by(-3.0), Some(0.0));
    assert_eq!(pinch.move_by(f64::NAN), None);
    assert!(pinch.end());
    assert_eq!(pinch.move_by(1.0), None);
    assert!(!pinch.end());
    assert!(!pinch.active());
}

/// Screen configs as an iPhone Duo simulator reports them for each way of holding the device
/// (recorded by T3).
#[track_caller]
fn reads(id: u32, orientation: DeviceOrientationValue, angle: f64, fold: DuoFold, phone_vertical: bool) {
    let state = duo_fold_state(&screen(Some(id), orientation, Some(angle)));
    assert_eq!(state, DuoFoldState { fold, stand: false, phone_vertical, settled: true });
}

/// ts: reads a ${name}
#[test]
fn reads_how_the_phone_is_held() {
    // A vertical and a horizontal phone closed, a book, a laptop, and a half-open book.
    reads(1, Portrait, 0.0, DuoFold::Closed, true);
    reads(1, LandscapeRight, 0.0, DuoFold::Closed, false);
    reads(3, LandscapeLeft, 180.0, DuoFold::Open, true);
    reads(3, PortraitUpsideDown, 180.0, DuoFold::Open, false);
    reads(3, LandscapeLeft, 90.0, DuoFold::Half, true);
}

/// ts: a display handoff is unsettled while the cover reports the inner display's orientation
#[test]
fn a_display_handoff_is_unsettled_while_the_cover_reports_the_inner_orientation() {
    let handoff = [(1, Portrait), (1, LandscapeLeft), (3, LandscapeLeft)];
    let settled = handoff.map(|(id, orientation)| duo_fold_state(&screen(Some(id), orientation, Some(90.0))).settled);
    assert_eq!(settled, [false, false, true]);
    assert!(!duo_screen_settled(&screen(Some(3), Portrait, Some(0.0))));
}

/// ts: stands are marked so the fold group does not claim them, and missing fields fall back like the 3D view
#[test]
fn stands_are_marked_and_missing_fields_fall_back_like_the_3d_view() {
    let laptop = DuoScreen { hinge_pose: Some(DuoPose::Laptop), ..screen(Some(3), Portrait, Some(90.0)) };
    assert_eq!(
        duo_fold_state(&laptop),
        DuoFoldState { fold: DuoFold::Half, stand: true, phone_vertical: false, settled: true }
    );
    let closed = duo_fold_state(&screen(Some(1), Portrait, None));
    assert_eq!((closed.fold, closed.phone_vertical), (DuoFold::Closed, true));
    // Without a display ID the 3D view draws the open inner panel, so the controls do too.
    let open = duo_fold_state(&screen(None, LandscapeLeft, None));
    assert_eq!((open.fold, open.phone_vertical), (DuoFold::Open, true));
}

/// ts: a stand rotates back to how the phone was held, in the frame of the display receiving it
#[test]
fn a_stand_rotates_back_to_how_the_phone_was_held() {
    assert_eq!(duo_hold_orientation(true, Some(3)), LandscapeLeft);
    assert_eq!(duo_hold_orientation(true, Some(1)), Portrait);
    assert_eq!(duo_hold_orientation(false, Some(1)), LandscapeLeft);
    assert_eq!(duo_hold_orientation(false, Some(3)), PortraitUpsideDown);
    // The rotation it asks for reads back as the hold it meant, on either display.
    for id in [1, 3] {
        for vertical in [true, false] {
            let orientation = duo_hold_orientation(vertical, Some(id));
            assert_eq!(duo_fold_state(&screen(Some(id), orientation, None)).phone_vertical, vertical);
        }
    }
}
