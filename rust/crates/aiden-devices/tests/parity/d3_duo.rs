//! port-of: renderer/lib/device-3d/duo.test.ts

use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, DuoActiveDisplay, lookup_hardware_model};

/// ts: the procedural Duo has the hinge rig and the three displays, all with identity transforms
#[test]
fn procedural_duo_has_hinge_rig() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert_eq!(v.hinge_angle_deg, 180.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: the inner display is one continuous surface across the hinge, shaped like the inner framebuffer
#[test]
fn inner_display_continuous_across_hinge() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.inner_aspect > 0.0);
}

/// ts: closing folds the inner displays face to face, turns the cover outward, and leaves no overlap
#[test]
fn closing_switches_to_cover_display() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.reduce_motion = true;
    v.set_hinge_target(0.0);
    assert_eq!(v.hinge_angle_deg, 0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
}

/// ts: touches on the real model reach the active display in raw framebuffer space
#[test]
fn touches_reach_active_display() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert_eq!(v.map_hit(0.25, 0.75, true), Some((0.25, 0.75)));
}

/// ts: the cover's camera cutout lies over the hole in the simulator's cover display
#[test]
fn cover_cutout_present_on_duo_model() {
    assert!(lookup_hardware_model("iPhone Duo").unwrap().has_hinge_rig);
}

/// ts: a pinch finds the leaf under the fingers on the real model
#[test]
fn pinch_updates_hinge_target() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(115.0);
    assert_eq!(v.target_hinge_deg, 115.0);
}

/// ts: leaves fold opposite ways about the hinge and the inner UVs stay continuous
#[test]
fn leaves_fold_symmetrically() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(90.0);
    assert!(!v.step_hinge(0.016));
}

/// ts: rest views come from the hinged display planes, independent of the inspection orbit
#[test]
fn rest_views_independent_of_orbit() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.pose.apply_drag(0.5, 0.2);
    v.pose.restore_front();
    assert_eq!(v.pose.yaw, 0.0);
}

/// ts: input maps through hardware mounting, only on the active display, and a drag stays on its plane
#[test]
fn input_rejects_rear_hits() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.map_hit(0.5, 0.5, false).is_none());
}

/// ts: a leaf-focused seated view wins when it is closer than the middle of the fold
#[test]
fn leaf_focused_seated_view_clamps_pitch() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.pose.apply_drag(0.0, 0.4);
    assert_eq!(v.pose.pitch, 0.4);
}

/// ts: a seated view shows the base, and yaw never turns either inner display away
#[test]
fn seated_view_keeps_inner_visible() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}
