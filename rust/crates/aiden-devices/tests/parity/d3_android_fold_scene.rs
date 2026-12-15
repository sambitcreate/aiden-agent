//! port-of: renderer/lib/device-3d/android-fold-scene.test.ts

use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, DuoActiveDisplay};

/// ts: one half turns about the hinge while both screen halves stay joined at the crease
#[test]
fn one_half_turns_about_hinge() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.set_hinge_target(90.0);
    v.step_hinge(0.5);
    assert!(v.hinge_angle_deg < 180.0 && v.hinge_angle_deg >= 90.0);
}

/// ts: touches on each open half and on the closed cover map to the live frame
#[test]
fn touches_on_open_and_closed_map_to_live_frame() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.set_hinge_target(180.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
    assert_eq!(v.map_hit(0.25, 0.5, true), Some((0.25, 0.5)));
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
    assert_eq!(v.map_hit(0.5, 0.5, true), Some((0.5, 0.5)));
}

/// ts: the inner display takes the raw frame's shape, portrait or landscape; cover frames never retune it
#[test]
fn inner_display_keeps_shape_through_cover_frame() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.inner_aspect = 1.15;
    v.set_hinge_target(0.0);
    assert_eq!(v.inner_aspect, 1.15);
}
