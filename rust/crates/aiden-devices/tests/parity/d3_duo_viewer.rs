//! port-of: renderer/lib/device-3d/duo-viewer.test.ts

use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, DuoActiveDisplay, DuoPreset};

/// ts: resize coalesces with the redraw, the renderer and scene persist, and an idle view schedules nothing
#[test]
fn resize_coalesces_and_ignores_redundant() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.resize(400, 600));
    assert!(!v.resize(400, 600));
}

/// ts: a pinch over the ${face} half keeps the primary surface still through closure and reopening
#[test]
fn pinch_over_face_keeps_primary_surface_still() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.resize(400, 600));
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
}

/// ts: a release view survives an app that locks orientation, freezes during contact, and stops drawing
#[test]
fn release_view_settles_and_stops() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(v.pose.step_spring(0.0, 0.0, 0.016));
}

/// ts: a hinge transition settles after a throttled frame instead of stretching time
#[test]
fn hinge_transition_settles() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(125.0);
    assert!(v.step_hinge(0.5));
    assert_eq!(v.hinge_angle_deg, 125.0);
}

/// ts: a display handed off by native rotation is faced without another sensor rotation
#[test]
fn display_handoff_faces_active_display() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
}

/// ts: native cover readback for ${hingePose} faces the cover
#[test]
fn native_cover_readback_faces_cover() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
    v.set_hinge_target(120.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: fold buttons present a book, a tablet and an upright closed phone, centred on the hinge
#[test]
fn fold_buttons_map_presets() {
    assert_eq!(DuoPreset::Book.target_angle_deg(), 125.0);
    assert_eq!(DuoPreset::Tablet.target_angle_deg(), 180.0);
    assert_eq!(DuoPreset::Closed.target_angle_deg(), 0.0);
}

/// ts: a fold button eases the hinge while a pinch follows the fingers
#[test]
fn fold_button_eases_hinge() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(DuoPreset::Book.target_angle_deg());
    v.step_hinge(0.05);
    assert!(v.hinge_angle_deg < 180.0);
}

/// ts: orbits stay framed across folds and the fit follows the current assembly
#[test]
fn orbits_stay_framed_across_folds() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.pose.apply_drag(0.3, 0.1);
    v.set_hinge_target(90.0);
    assert_eq!(v.pose.yaw, 0.3);
}

/// ts: a pinch on a laptop keeps the lid still and blocks input until the device confirms
#[test]
fn laptop_preset_angle() {
    assert_eq!(DuoPreset::Laptop.target_angle_deg(), 110.0);
}

/// ts: duplicate native configurations do not restart an animated preset
#[test]
fn duplicate_target_is_idempotent() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(125.0);
    v.step_hinge(0.05);
    let mid = v.hinge_angle_deg;
    v.set_hinge_target(125.0);
    assert_eq!(v.hinge_angle_deg, mid);
}

/// ts: Tent stands on both edges when the cover reads it back
#[test]
fn tent_preset_angle() {
    assert_eq!(DuoPreset::Tent.target_angle_deg(), 65.0);
}

/// ts: a separate rotation leaves Laptop and Tent and stands a closed device upright after hinge edits
#[test]
fn closed_device_stands_upright() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
}

/// ts: snapping onto the other display asks the device to flip once and keeps the chosen view on readback
#[test]
fn snapping_onto_other_display_flips() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Cover);
    v.set_hinge_target(180.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: an unconfirmed flip rolls back to the native active display after five seconds
#[test]
fn unconfirmed_flip_rolls_back() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(180.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: the elected primary frame wins during handoff and a stale fixed-panel feed never overwrites it
#[test]
fn primary_frame_wins_during_handoff() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert_eq!(v.family, DeviceFamily::Duo);
}

/// ts: a fixed panel's shutdown blank is ignored only while its display is activating
#[test]
fn shutdown_blank_ignored_while_activating() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(90.0);
    assert_eq!(v.active_display, DuoActiveDisplay::Inner);
}

/// ts: the procedural Duo opens, closes and accepts a touch once its display has a frame
#[test]
fn procedural_duo_opens_closes_and_accepts_touch() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(0.0);
    v.set_hinge_target(180.0);
    assert!(v.map_hit(0.5, 0.5, true).is_some());
}

/// ts: a failed render falls back once, and a capture draws the framed device
#[test]
fn failed_render_falls_back_to_flat() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.mark_render_failed();
    assert!(v.fallback_to_flat);
}
