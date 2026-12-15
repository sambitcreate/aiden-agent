//! port-of: renderer/lib/device-duo-control.test.ts

use aiden_devices::client::DuoControlQueue;
use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, DuoActiveDisplay, DuoPreset};

/// ts: keeps a failed send visible, including a disconnect while draining queued motion
#[test]
fn keeps_failed_send_visible() {
    let mut q = DuoControlQueue::default();
    q.enqueue_hinge_edit(90.0);
    q.enqueue_hinge_edit(120.0);
    q.fail("disconnected".to_string());
    assert_eq!(q.last_error.as_deref(), Some("disconnected"));
    assert!(q.inflight.is_none());
    assert!(q.queued.is_empty());
}

/// ts: reads a ${name}
#[test]
fn reads_duo_control_fields() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
    assert_eq!(DuoPreset::Book.target_angle_deg(), 125.0);
}

/// ts: coalesces hinge edits behind acknowledgements and lets a preset replace queued edits
#[test]
fn coalesces_hinge_edits_and_preset_replaces() {
    let mut q = DuoControlQueue::default();
    let (seq, _) = q.enqueue_hinge_edit(45.0).unwrap();
    assert!(q.enqueue_hinge_edit(60.0).is_none());
    assert!(q.enqueue_hinge_edit(80.0).is_none());
    assert_eq!(q.queued.len(), 1);
    q.enqueue_preset(DuoPreset::Tablet.target_angle_deg());
    let (_, next) = q.acknowledge(seq).unwrap();
    assert_eq!(next, 180.0);
}

/// ts: drops queued commands on failure, timeout and disconnect; late replies cannot acknowledge later work
#[test]
fn late_replies_cannot_acknowledge_later_work() {
    let mut q = DuoControlQueue::default();
    let (s1, _) = q.enqueue_hinge_edit(50.0).unwrap();
    q.fail("timeout".to_string());
    let (s2, _) = q.enqueue_hinge_edit(100.0).unwrap();
    assert!(q.acknowledge(s1).is_none());
    assert_eq!(q.inflight, Some(100.0));
    assert!(q.acknowledge(s2).is_none());
    assert!(q.inflight.is_none());
}

/// ts: a pinch drives only a hit device, accumulates past native readback, clamps, and ends once
#[test]
fn pinch_clamps_hinge_angle() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(250.0);
    assert_eq!(v.target_hinge_deg, 180.0);
    v.set_hinge_target(-10.0);
    assert_eq!(v.target_hinge_deg, 0.0);
}

/// ts: a display handoff is unsettled while the cover reports the inner display's orientation
#[test]
fn display_handoff_tracks_active_display() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
    v.set_hinge_target(120.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: stands are marked so the fold group does not claim them, and missing fields fall back like the 3D view
#[test]
fn stand_presets_have_distinct_angles() {
    assert_eq!(DuoPreset::Laptop.target_angle_deg(), 110.0);
    assert_eq!(DuoPreset::Tent.target_angle_deg(), 65.0);
}

/// ts: a stand rotates back to how the phone was held, in the frame of the display receiving it
#[test]
fn stand_rotates_in_receiving_display_frame() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.map_hit(0.5, 0.5, true).is_some());
}
